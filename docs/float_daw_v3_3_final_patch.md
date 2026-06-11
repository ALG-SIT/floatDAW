# Float DAW v3.3 実装直前パッチ

作成日: 2026-06-11
位置づけ: v3本体 / v3.1補遺 / v3.2修正への**最終パッチ**。中心設計は変更しない。
前提: v3.2レビュー(9.6/10)の必須修正9項目に対応する。本書の反映をもって設計フェーズを終了し、実装(Phase 0)へ移行する。

修正の核は1つ: **TimeBaseをClipPlacementだけの話にせず、Clipモデル全体(長さ・source範囲・fade)へ波及させきる。** これを怠ると、実装後に `BeatRange` と `SampleRange` が混在して崩れる。

---

## 1. Clipデータモデルの再定義(必須修正1・2)

v3 §3.1の `Clip { range: BeatRange, content }` を**廃止**し、以下に置換する。

### 1.1 ClipPlacement: 不正状態が作れない型へ

v3.2の `struct ClipPlacement { anchor, timebase }` は `Musical anchor + AbsoluteSample timebase` という不正な組合せを型として作れた。enumに統合する(レビュー案A)。

```rust
const TICKS_PER_QUARTER: i64 = 960_000;

enum ClipPlacement {
    Musical  { start: BeatTick },     // tempo変更でsample位置が動く
    Absolute { start: SampleTime },   // tempo変更で不動
}

impl ClipPlacement {
    fn timebase(&self) -> TimeBase {
        match self {
            ClipPlacement::Musical { .. }  => TimeBase::Musical,
            ClipPlacement::Absolute { .. } => TimeBase::AbsoluteSample,
        }
    }
    fn resolve_to_sample(&self, tempo_map: &TempoMap) -> SampleTime {
        match self {
            ClipPlacement::Musical { start }  => tempo_map.beat_to_sample(*start),
            ClipPlacement::Absolute { start } => *start,
        }
    }
}
```

`TimeBase` は導出値(method)であって保存フィールドではない。シリアライズもenumのタグで表現する。

### 1.2 Clip全体

```rust
struct Clip {
    id: ClipId,
    placement: ClipPlacement,    // タイムライン上の開始位置
    extent: ClipExtent,          // タイムライン上の長さ
    content: ClipContent,        // source側の参照(下記)
    fades: ClipFades,
    gain: Db,
}

enum ClipExtent {
    Musical { len: BeatTick },
    Samples { len: i64 },
}

enum ClipContent {
    Audio(AudioClipContent),
    Midi(MidiClipContent),
}

struct AudioClipContent {
    media_id: MediaId,
    source_start: SampleTime,    // media/proxy内の絶対sample位置(常にsample単位)
    source_len: i64,             // source側のsample長(常にsample単位)
    stretch: StretchMode,        // None / Rate(f64) / FitMusicalLength
}

struct MidiClipContent {
    notes: Vec<Note>,            // note時刻はclipローカルのBeatTick
    local_start: BeatTick,       // clip内コンテンツの先頭オフセット
    local_len: BeatTick,
}
```

**source側とtimeline側を完全に分離する**のがこのモデルの要点:

- **source範囲(`source_start` / `source_len`)は常にsample単位。** メディアファイル内の位置に音楽時間は存在しない
- **timeline側(placement / extent)はclipごとにMusical / Samplesを選べる**
- timeline durationとsource durationは独立に表現できる(stretchがその橋渡し)

### 1.3 組合せの基本方針

```text
音声クリップ自由配置(既定):
  placement = Absolute, extent = Samples, source = samples
  → tempo変更で何も動かない・伸びない

グリッドベースMIDI(既定):
  placement = Musical, extent = Musical
  → tempo変更で位置・長さとも音楽的に追従

音声クリップ音楽的配置:
  placement = Musical, extent = Samples(既定)
  → tempo変更で「開始位置だけ」動く。長さ・再生rateは変わらない
  → 長さも追従させたい場合のみ、明示的に
     extent = Musical + stretch = FitMusicalLength を選択する
     (暗黙のtime stretchは絶対にしない)
```

最後の「音声×Musical配置はstartだけ追従、長さは不変」が既定である理由: 暗黙のstretchは音質劣化を黙って混入させるため、ユーザー/AIの明示操作がない限り発動しない、をFloat DAWの規律とする。

### 1.4 受け入れ条件(Phase 0)

```text
- audio clip startをsample単位で置ける
- audio clip source offset(source_start)がsample単位で保持される
- timeline duration(extent)とsource duration(source_len)が別々に表現できる
- tempo変更時、Musical配置のaudio clipはstartだけ動き、
  stretch指定がない限り長さ・rateは変わらない
- MIDI clipはplacement / extent / notesがすべてMusicalで整合する
- ClipPlacementが不正状態を作れない型である(コンパイル時保証)
- clip extent / fade / source rangeのsave/load roundtripが一致する(Phase 1)
```

---

## 2. SetClipTimebaseの量子化誤差(必須修正3)

v3.2の「位置は動かさない。表現だけ変わる」を**削除**する。PPQ=960,000でも、任意tempo・任意SRで全sample位置が整数BeatTickに対応する保証はなく、Absolute→Musical往復のサンプル完全一致は成立しない場合がある。

```text
SetClipTimebase の確定仕様:
- Musical → Absolute: 現在のresolved sampleをそのまま保存するため、サンプル単位で位置不変
- Absolute → Musical: 最も近いBeatTickへquantizeする
- quantize_error_samples をStructuredDiffに必ず含める
- errorが0でない場合、UI(およびAIへのdiff)に「±N samplesずれる」と明示する
- AIがこのCommandを使う場合、explain側にも誤差が透過する
  (説明可能性の事実部分に量子化誤差が含まれる)
```

```rust
struct SetClipTimebaseDiff {
    clip: ClipId,
    old_placement: ClipPlacement,
    new_placement: ClipPlacement,
    quantize_error_samples: i64,
}
```

受け入れ条件の修正: v3.2 §1.5の「Musical→Absolute→Musical往復で位置不変」を「**Musical→Absolute方向は常に位置不変。Absolute→Musical方向はquantize_error_samplesが正確に報告される**」へ差し替える。

将来、サンプル完全保持が必要になった場合の退路として `Musical { start, sample_residual: i32 }` 方式をdocsに残す(Phase 0では採用しない。Musical clipがsample residualを持つ概念複雑性が現段階では割に合わない)。

---

## 3. DurationValueの導入(必須修正4)

長さ・範囲を表すすべての箇所に共通型を使い、`BeatRange` / `SampleRange` の野良混在を防ぐ。

```rust
enum DurationValue {
    Musical(BeatTick),
    Samples(i64),
}

struct ClipFades {
    fade_in:  Option<Fade>,
    fade_out: Option<Fade>,
}

struct Fade {
    len: DurationValue,
    curve: FadeCurve,
}
```

適用先と段階:

```text
適用先: ClipExtent / Fade length / Automation point domain /
        Render range / Loop region / Selection range

Phase 0 必須:
  - audio clipの Samples duration
  - fade length の Samples 対応(波形編集の既定。1サンプル単位のフェードが切れること)
Phase 0–2:
  - automationは未実装またはMusical only(制約として明記)
Phase 3 までに確定:
  - AutomationLaneに timebase を持たせるか、Track/Clip timebaseに従属させるかを決定する
  - plugin automationがsample offset eventとしてRTへ渡ることを検証する
```

---

## 4. RT processorへの制御イベント経路(必須修正5・9)

### 4.1 問題の確認

v3.2でcontrol側とRT側を分離したが、「Service/Mainでの変更(param・automation・bypass)をどうRT側 `RtPluginProcessor` に届けるか」が未定義だった。RT pathからService所有のcontrolには触れないので、専用の通信路が要る。

### 4.2 二段構成: ScheduledEvent(絶対時刻)→ BlockEvent(ブロック内offset)

```rust
// Service / Graph compiler側: 絶対サンプル時刻で保持
struct ScheduledEvent {
    absolute_sample: SampleTime,
    target: EventTarget,           // どのprocessorか
    event: PluginEvent,
}

// RT側: ブロック内オフセットに変換済み
struct BlockEvent {
    sample_offset: u32,            // 0 <= offset < block_len
    event: PluginEvent,
}

enum PluginEvent {
    SetParam      { param_id: ParamId, value: f64 },
    BeginGesture  { param_id: ParamId },
    EndGesture    { param_id: ParamId },
    Bypass        { enabled: bool },
}

struct RtPluginProcessor {
    process_state: PluginProcessState,
    event_queue: RtEventQueue<BlockEvent>,   // preallocated / lock-free(SPSC)
}
```

```text
規律:
- Service/Main側がevent_queueへ書く。RT側はprocess block開始時に読み、
  sample_offsetに従ってblock内で適用する
- block境界をまたぐeventはScheduledEvent段階でGraph compiler/Serviceが分配する
  (RT側で未来のeventを保持しない)
- queueはpreallocated・lock-free。満杯時は最新値で潰す(SetParamは last-write-wins、
  gesture/bypassは欠落させない予約枠を持つ)
- preset load / state_blob load はRT中に行わない:
  新しいprocessorをService側でinstantiate+state load → graph swap → 旧processorは
  basedrop経由でretire(v3.2 §2.2のretireシーケンスに乗せる)
```

### 4.3 CLAPとの整合(調査による裏付け)

この設計はCLAP本体のイベントモデルと1:1で対応する。CLAPの `clap_event_header.time` は「process bufferの先頭からのsample offset」であり、`BlockEvent.sample_offset` はそのまま `header.time` に写像できる。BeginGesture/EndGestureも `CLAP_EVENT_PARAM_GESTURE_BEGIN/END` に対応。つまりPhase 3でCLAP hostを実装するとき、**Float DAW内部イベント→CLAPイベントの変換は形を変えない詰め替えで済む**。VST3のパラメータキューも同様にブロック内sample offsetベースのため、同じBlockEventから生成できる。

受け入れ条件(Phase 0): RT processor event queueの最小実装がある(SetParamのみでよい)。Phase 2: scheduled event → block event変換のテストがある(block境界またぎ・同一サンプル複数event・queue満杯)。

---

## 5. Preview fidelity(必須修正6)

offline preview graphで外部plugin instanceの複製(instantiate+state load)が失敗した場合のUXを定義する。

```rust
enum PreviewFidelity {
    Full,
    Degraded { warnings: Vec<PreviewWarning> },   // 一部pluginがbypass等
    Failed   { error: PreviewError },
}
```

```text
Preview build failure規律:
- BuiltInのみのchainなら必ずpreview可能(これがPhase 2の体験の床)
- 外部plugin instantiate失敗時:
  1. 該当pluginをbypassしてpreviewを続行
  2. UIに「このpluginはpreviewで再現できません」と表示
  3. compare_previewの結果に fidelity = Degraded を付す
- state load失敗はpreview失敗として扱うが、propose/execute対象のBatch自体は破棄しない
  (previewできないことと、編集が不正であることは別)
- AI側への透過: analyze結果・compare結果にfidelityを必ず含め、
  Degradedのとき、AIの説明が「完全な再現ではない」と言えるようにする
```

受け入れ条件(Phase 2): PreviewFidelityがUIに反映される。degraded preview時にAI説明が「完全再現ではない」と表示できる。

---

## 6. Save TransactionのPhase分割(必須修正7)

全部をPhase 0に積むと重く、曖昧にすると後回しになりすぎる。最低限を固定する。

```text
Phase 0 minimum(これを満たさないPhase 0完了はない):
- project.json.tmp → fsync → atomic replace
- project.json.bak 1世代
- manifest current(project_json_hashのみ)
- Load rule: UseCurrent / UseProjectBak まで

Phase 1 full:
- staging/
- blobs / proxy refs(参照管理)
- autosave世代 + recovery
- crash point matrix(全ステップkillテスト)
- GC遅延削除
```

---

## 7. Phase 0のTauri UI構成(必須修正8)

**案Aを採用: Phase 0はsingle webview。**

```text
- single main window / single webview
- capabilityは最小IPC(thin façade: apply_batch / query_state / subscribe_events)のみ
- AIパネルは同一React app内のペインとして実装
- destructive確認ダイアログはCore-owned(WebViewが侵害されても確認をバイパスできない
  ようにネイティブダイアログをCore側から出す)
- multi-webview分離(main-editor / ai-panel)はPhase 2で再検討
- ただしTauri command exposureはPhase 0からdeny-by-default思想で設計する
  (v3.2 §10の custom command ACL permission / capability lint は維持。
   single webviewでも「登録commandを最小化し明示許可する」習慣を最初から固定する)
```

理由: Phase 0の検証対象はDAWの核(CommandBus / Audio / Time / Save)であり、webview分割はevent bus・layout・focus管理のコストだけ増やす。セキュリティ境界はCore側のdeny-by-default+Core-owned確認ダイアログで担保できる。

---

## 8. Phase受け入れ条件への追記(差分のみ)

```text
Phase 0(追加・修正):
- ClipPlacementが不正状態を作れない型(§1.1)
- AudioClipContentのsource_start/source_lenがsample単位で保持(§1.2)
- audio clip start / duration / fadeがsample単位で扱える(§1.4 / §3)
- SetClipTimebase Absolute→Musical時にquantize_error_samplesが出る(§2)
- RT processor event queue最小実装(SetParamのみ)(§4)
- Save Transaction Phase 0 minimumを満たす(§6)
- UIはsingle webview。Core側permissionはdeny-by-default(§7)

Phase 1(追加):
- Save Transaction fullへ拡張、crash point matrixがfull仕様で通る(§6)
- clip extent / fade / source rangeのsave/load roundtripが通る(§1.4)

Phase 2(追加):
- PreviewFidelityがUIとAI説明に反映される(§5)
- scheduled event → block event変換のテストがある(§4)

Phase 3(追加):
- automation timebaseを正式決定(§3)
- plugin automationがsample offset eventとしてRTへ渡ることを検証(§4)
- CLAP wrapper経由のparameter event timing検証(BlockEvent→clap_event_header.time写像)(§4.3)
```

---

## 9. 対応表(v3.2レビュー§4への対応)

| 必須修正 | 対応箇所 |
|---|---|
| 1. ClipモデルのTimeBase対応(placement/extent/content/source) | §1 |
| 2. ClipPlacementの不正状態不能化(enum化) | §1.1 |
| 3. SetClipTimebaseの量子化誤差明文化 | §2 |
| 4. DurationValue導入(Phase 0はsample duration + sample fade) | §3 |
| 5. RT processor制御event queue(preset/stateはswap) | §4 |
| 6. Preview fidelity(Full/Degraded/Failed) | §5 |
| 7. Save TransactionのPhase 0 minimum / Phase 1 full分割 | §6 |
| 8. Phase 0 UI構成の決定(single webview / 案A) | §7 |
| 9. Block event scheduler(absolute→block offset変換) | §4.2 |

---

## 10. 設計フェーズの完了宣言

v3.3の反映をもって、Float DAWの設計ドキュメント体系は次の構成で確定する:

```text
float_daw_architecture_v3.md           : 本体(中心設計・全体構造)
float_daw_v3_1(実装仕様補遺 A〜J)      : 低レベル境界仕様
float_daw_v3_2_pre_implementation_fixes : Time Model / RT ownership ほか修正
float_daw_v3_3(本書)                   : Clipモデル統合・イベント経路・最終確定
```

以降の変更は「設計レビュー」ではなく、実装中の発見をADR(Architecture Decision Record)として`docs/adr/`に積む運用へ移行する。実装の入口は確定済み:

1. `float-core`: BeatTick / SampleTime / TempoMap / ClipPlacement / Clip + property test一式(§1の受け入れ条件をテストとして先に書く)
2. basedrop採用ゲートPoC(graph swap stress 10,000回)

この2つは独立して並行着手できる。
