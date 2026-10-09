# RTグラフのepochによるメモリ回収

設計日: 2026-06-11。採用条件: `basedrop`が採用ゲートを満たせない、または継続利用できない場合。切り替えは失敗条件を再現した後の別の設計判断とする。

## 所有するデータ

RT側の読者とService側の公開者を各一つに限定する。複数の読者や公開者を使う場合は、別の安全性証明が必要になる。

```rust
struct PublishedGraph {
    graph: CompiledGraph,
    processor_ids: Box<[InstanceId]>,
}

struct RtGraphExchange {
    current: AtomicPtr<PublishedGraph>,
    rt_epoch: AtomicU64,
}

struct RetiredGraph {
    graph: NonNull<PublishedGraph>,
    retire_epoch: u64,
    retired_at: Instant,
    retired_swap: u64,
}

struct RetiredGraphQueue {
    // Service thread only; it is not an RT message queue.
    pending: VecDeque<RetiredGraph>,
}

struct RuntimePluginEntry {
    control: PluginControlSide,
    processor: Option<Box<RtPluginProcessor>>,
    published_graph_refs: usize,
    removal_requested: bool,
}
```

`CompiledNode::Plugin`は`NonNull<RtPluginProcessor>`を持ち、Serviceのregistryがprocessorのallocationを所有する。`processor_ids`はグラフに含まれるpointerの所有をService側で管理するために使う。RT側はregistryを検索しない。

このqueueをイベントや録音のFIFOに使わない。その用途には`rtrb`など事前確保したSPSC ring bufferを使う。

## 公開と回収

RT epochはcallbackがpointerを使っている間を奇数、休止中を偶数で表す。次の順序とmemory orderingを使う。

```text
RT callback:
1. rt_epoch += 1 (Release): enter an odd, active epoch.
2. Load current graph (Acquire).
3. Process the fixed block. Graph and processor pointers may not escape the callback.
4. rt_epoch += 1 (Release): enter the next even, quiescent epoch.

Service publish:
1. Build PublishedGraph and increment every referenced processor's graph refcount.
2. Atomically swap current to the new graph (AcqRel).
3. Read rt_epoch (Acquire) and enqueue the old graph with that observed epoch.
4. Never free the old graph or its processors in the publish operation.
```

古いグラフは猶予期間を経て回収する。`retire_epoch`が奇数なら、それより後の偶数を待つ。偶数なら、二回以上のincrementを経た偶数を待つ。Serviceがepochを読んでからpointerのswapが見えるまでに始まったcallbackも、この二つ目の条件で扱う。

epochのwraparoundはwrapping comparisonで扱うか、shutdownとrestartの境界にする。整数の`>=`だけで判定しない。

Serviceの定期処理とRT終了後に`collect_quiescent()`を呼ぶ。回収できるentryは次の順で解放する。

1. Service側で`Box<PublishedGraph>`を復元してdropする。
2. 参照していたprocessorの`published_graph_refs`を減らす。
3. `removal_requested && published_graph_refs == 0`のinstanceのRT processorをdropする。
4. processorのdrop完了後に`control.deactivate()`を呼び、controlをdropする。

## 回収の契機

Serviceの定期処理、グラフを続けて交換した後、RT threadのjoin後、保留したグラフが非RT側の閾値を超えた場合に回収する。定期処理の間隔は、例えば1〜16回の交換を上限として決める。

backpressureはServiceの新しいグラフ公開を遅らせられるが、RTを待たせたりRT側で回収したりしない。

## RT側の制約

- allocation、deallocation、lock、syscall、registry検索、queueの拡張を行わない。
- グラフを参照するactive callbackは一つだけとする。
- グラフとprocessorのpointerをcallback epochの外へ持ち出さない。
- RT側で`Box`、`Vec`、`Arc`、Serviceの所有tokenを構築・dropしない。
- RT稼働中のグラフpointerはnon-nullにする。
- processorを参照した全グラフの猶予期間と回収が終わるまでcontrolをdeactivateしない。

`AtomicPtr`と`NonNull<RtPluginProcessor>`の参照、Serviceでの`Box::from_raw`には局所的なunsafeが必要になる。既存の許可された境界に限定し、安全条件とMiriテストを持つ小さなmoduleで扱う。

## basedropとの違い

| basedrop | epoch方式 |
| --- | --- |
| `Shared<CompiledGraph>` | Serviceが所有する`Box<PublishedGraph>`と公開pointer |
| nodeの`Shared<RtPluginProcessor>` | `NonNull<RtPluginProcessor>`とServiceの参照数管理 |
| `SharedCell::get()` | `RtGraphGuard::enter()`とdropによるepoch更新 |
| `SharedCell::replace()` | `publish(Box<PublishedGraph>)`と古いpointerのqueue登録 |
| `Collector::collect()` | `RetiredGraphQueue::collect_quiescent(rt_epoch)` |
| crateが担うlifetimeの安全性 | Float DAWが担う証明とunsafe境界 |

グラフをまたぐprocessorの共有は自動ではない。compilerが`processor_ids`を重複排除し、公開前に参照数を増やし、古いグラフの回収時に一度だけ減らす。

## 切り替えの費用と再評価

PoCの切り替え見積もりは2〜4日、約300〜500行で、pointer交換、epoch guard、回収queue、所有管理、テストを含む。Miri、stress、allocation hook、shutdown、wraparound、停止したRTのテストに別途2〜3日を見込む。製品への採用には追加のレビューが必要になる。

グラフ走査と寿命の監査は再利用できる。`SharedCell`、nodeの`Shared`、Collector、回収計画の完了判定を置き換える。生pointerの安全性証明を製品側が持つため、後の並行処理変更もその証明を点検する。

次の条件で代替方式を再評価する。

- basedropがstress、allocation、Miri、sanitizer、対象OSのテストに失敗する。
- Rustの更新で未定義動作またはmemory orderingの問題が分かる。
- 安全性や移植性の問題を残したまま依存の保守が止まる。
- 複数のRT読者、重なるcallback、callback外に残るpointerが必要になる。
- Collectorの遅延やqueue増加に上限を設けられなくなる。
