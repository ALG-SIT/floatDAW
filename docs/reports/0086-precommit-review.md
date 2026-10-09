# Phase 0086 マージ前レビュー: 未コミットの編集がライブ音声へ漏れる問題

## 対象

| 項目 | 内容 |
| --- | --- |
| 対象 | PR6（コミット `92b3934`） |

## 結論

指摘された問題は実在した。`EngineService::apply_batch` は、commit の前に、ライブの組み込みプロセッサへパラメータを書き込んでいた。その batch が権限拒否（確認待ち）またはコンパイル失敗で reject されても、書き込んだ値はライブ音声に残った。

プロジェクト状態（revision と history）は原子的に扱われており、正しい。壊れていたのは、「CommandBus が拒否した編集は聞こえてはならない」という監査可能性の側の境界である。

修正はプロセッサプール側で行った。**adopt を、コンパイルが書き込む値がライブの値と一致している場合に限って許可する。** 値が変わるエフェクトは、従来どおり新しいインスタンスとして作り直す。そのため、コンパイルが音を変えることはなく、音が変わるのは publish（commit 後）だけになる。

## 根拠

1. `crates/float-core/src/command_bus.rs:673`
   `check_permission` は `ApplyMode::Propose` の場合、destructive の判定と確認要求の判定より前に `Ok(())` を返す。つまり、propose の段階の draft は権限を通過したことを意味しない。
2. `crates/float-engine/src/service.rs:433-447`
   `apply_batch` は `bus.apply_batch(propose)` → `compile_reusing(draft.project(), …, live pool)` → `bus.commit_draft(execute)` の順に実行する。実際の権限判定は 3 番目に行われる。
3. `crates/float-engine/src/graph.rs:461-539`（修正前）
   `pool.adopt` は、現在レンダリング中のグラフが保持する `Arc<RtPluginProcessor>` をそのまま返す。直後に、次の 2 つのループが `set_parameter_rt` を呼ぶ。プロジェクトが名前を挙げていないパラメータを default へ戻すループと、プロジェクトのパラメータを適用するループである。組み込みプロセッサは内部可変なので、この書き込みは即座に可聴になる。
4. `crates/float-engine/src/graph.rs:1032-1048`（修正前）
   `builtin_processor_pool` は、publish 済みグラフの組み込みプロセッサを `Arc::clone` して渡すだけだった。そのプロセッサが現在どの値を保持しているかという情報を持っていなかった。

そのため、「構造コマンドとパラメータ変更が混ざった batch」は、確認拒否でもコンパイル失敗でも、未 commit のパラメータがライブのプロセッサに残る。
`undo` と `redo` は権限を先に評価するため、権限の面では問題ない。しかし、コンパイル失敗の経路は同じ欠陥を共有していた。

## 再現

テスト: `crates/float-engine/tests/playback_phase0.rs::a_rejected_batch_does_not_reach_the_live_effect`

reverb（`mix = 1.0`）を挿したトラックでバーストを再生し、テールだけが残る状態にする。そのうえで、`SetEffectParam(mix = 0.0)` と構造コマンドを 1 つ含む batch を投げ、次の 3 通りを比較する。

- `Attempt::None`（対照）: 何もしない。
- `Attempt::Unconfirmed`: `require_confirmation_for = [InsertEffect]`、`confirmed = false`。`CommandError::ConfirmationRequired` で拒否される。
- `Attempt::Uncompilable`: 再生可能なメディアに存在しない `MediaId` を使う `AddClip`。`GraphCompileError::MissingMedia` でコンパイルに失敗する。

どの拒否のケースでも、revision は増えず、`graph_swaps == 0` のままだった。プロジェクト状態は原子的である。
それでも修正前は、出力ブロックが対照と一致しなかった。

```
assertion `left == right` failed: the unconfirmed parameter reached the live processor
  left:  [-1.26e-4, 8.73e-5, -8.41e-5, …]   # 拒否後: reverb の wet が消えた
  right: [-1.87e-2, 1.29e-2, -1.24e-2, …]   # 対照: テールが残っている
```

RMS の差は約 148 倍だった。`Attempt::Uncompilable` 単独でも、同じ失敗が再現した。

## 修正

対象は `crates/float-engine/src/graph.rs`、`runtime.rs`、`service.rs` である。

- `CompiledGraph::builtin_processor_pool(&self, live_project: &Project)` に変更した。
  プールの各エントリに、そのプロセッサが現在保持しているパラメータを記録する。記録するのは commit 済みの project の `effect.params()` である。予測できない場合は `None` にする。
  - `state_ref` を持つエフェクト（state blob がパラメータの正）
  - 有効な plugin automation lane に駆動されているエフェクト（RT が値をずらしている）
- `BuiltinProcessorPool::adopt` に `params` 引数を追加した。plugin id と sample rate に加えて、**記録済みのパラメータがコンパイル対象のパラメータと完全に一致する場合にだけ**再利用を許可する。
- `compile_reusing` は、コンパイル対象の project 側で automation lane に駆動されているエフェクトを adopt しない。新しく追加された lane は、`graph.rs:606` で `points[0].value` を書き込むためである。
- adopt 時の「未指定パラメータを default へ戻すループ」を削除した。パラメータの一致が前提になったため、未指定パラメータの集合は前回と同じになり、そのループは定義上 no-op になる。
  プリセット読み込みの undo のように、パラメータが変わるケースでは adopt 自体が拒否され、default から作り直される。
- `EngineService` の 4 か所（`apply_batch` の 2 回、`undo`、`redo`）は、commit 済みの project をプールへ渡す。
  commit 後のフォールバック経路だけは例外である。ここでは commit 済みの project が到達すべき状態であり、書き込みが許可された状態でもある。そのため、従来どおり書き込みが起きる。コメントでそのことを明示した。

### 採用しなかった案

- **権限判定をコンパイルより前へ前倒しする**（`check_permission` の事前実行、または `undo` / `redo` と同じ `bus.clone()` → `apply_batch(execute)` → compile のパターン）。権限拒否は防げる。しかし、コンパイル失敗の経路が残り、`undo` / `redo` も救えない。十分ではないと判断した。
- **コンパイル時の書き込みを publish まで遅らせる**。全ケースを防ぎ、テールも完全に保持できる。ただし、`CompiledGraph` に遅延書き込みのリストを持たせる必要があり、`plugin_parameter_invalid` 警告の判定時期も動く。最小の修正ではない。
- 副作用を commit 後へ単に移す、権限を迂回する、機能を無効化する、テストを緩める。これらはいずれも採らない。

### 代償

構造編集と同じ batch で、同じエフェクトのパラメータも変えた場合、そのエフェクトのテール（reverb tail、delay line、detector state）は失われる。
パラメータだけの batch は、もともと compile を経由しない高速経路である。構造編集だけの batch（先行の 0075001 が守ろうとしたケース）は、従来どおりテールを保つ。`structural_rebuild_preserves_existing_effect_tails` は変更なしで通る。

新しい unsafe、ロック、RT 側の割り当ては追加していない。プール構築時の `BTreeMap` の clone は、非 RT のコントロールスレッドでだけ起きる。

## 検証

| コマンド | 結果 |
| --- | --- |
| `cargo test -p float-engine --test playback_phase0` | 成功（65 passed / 2 ignored） |
| `cargo test -p float-engine` | 成功（全 13 テストバイナリ、失敗 0） |
| `cargo clippy -p float-engine --all-targets -- -D warnings` | warning 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | warning 0 |
| `cargo fmt --all -- --check` | 差分なし |

追加した回帰テストは `a_rejected_batch_does_not_reach_the_live_effect` の 1 本である。権限拒否とコンパイル失敗の 2 ケースを含む。

### 未実行の範囲

- `cargo test --workspace` と、`apps/desktop` の `npm test` / `npm run build`。重いフルリポジトリの確認は、この報告の対象外とした。変更は `float-engine` 内に閉じている。変更した公開 API（`CompiledGraph::builtin_processor_pool`、`EngineRuntime::builtin_processor_pool`）の呼び出し元は `crates/float-engine/src/service.rs` だけである。
- Miri（`basedrop_adoption_gate`）。unsafe も共有メモリの意味論も変えていないため、対象外とした。
- 実機での試聴確認。テストは、RT コールバックの出力ブロックをビット単位で比較している。

## 変更ファイル

| ファイル | 変更の概要 |
| --- | --- |
| `crates/float-engine/src/graph.rs` | プールにライブのパラメータを記録し、adopt の一致条件を加えた。automation で駆動されるエフェクトを除外し、default 戻しのループを削除した |
| `crates/float-engine/src/runtime.rs` | `builtin_processor_pool` が commit 済みの project を受け取る |
| `crates/float-engine/src/service.rs` | 4 か所のプール構築に commit 済みの project を渡す |
| `crates/float-engine/tests/playback_phase0.rs` | 回帰テストを追加 |

## 今後の注意

- `apply_batch` が propose → compile → commit の順に進むこと自体は変わっていない。今回の修正は、「compile はライブ音声を変えない」という不変条件で安全性を保つものである。順序を変えたわけではない。
  compile の途中でライブのプロセッサへ書き込む新しい経路を加えるときは、この不変条件を壊さないこと。
- automation lane に駆動される組み込みエフェクトは、構造編集のたびに再インスタンス化される。テールの保持をそこまで広げるなら、上で採用しなかった「publish までの書き込み遅延」が次の候補になる。
