# Phase 0086 マージ前レビュー: 未コミットの編集が live audio へ漏れる問題

## メタ情報

| 項目 | 内容 |
| --- | --- |
| 対象 | PR6 / branch `fix/0086-precommit-review` / head `92b3934` |
| worktree | `/Volumes/FastSSD02/dev/floatAIDAW-pr6-review` |
| 使用サービス・エージェント | Claude Code |
| 使用モデル | Claude Opus 5 (`claude-opus-5`) |
| 役割 | 限定された安全性レビューと最小修正のみ（初期精査は親 Codex が実施済み） |
| 確認した指示 | `CLAUDE.md`、`AGENTS.md`、元リポジトリの `CLAUDE.local.md`（読み取りのみ） |

## 結論

親が提起した疑義は **true positive**。`EngineService::apply_batch` は commit 前に live の built-in processor へ
パラメータを書き込んでおり、その batch が権限拒否（確認待ち）またはコンパイル失敗で reject されても、書き込みは
live audio に残る。プロジェクト状態（revision、history）は正しく atomic なので、破綻しているのは
「CommandBus が拒否した編集は聞こえてはならない」という監査可能性の側の境界である。

修正は processor pool 側で行った。**adopt はコンパイルが書き込む値が既に live 値と一致している場合にのみ許可する。**
値が変わる effect は従来どおり新規インスタンス化されるため、コンパイル自体は決して音を変えず、音が変わるのは
publish（= commit 後）だけになる。

## 根拠

1. `crates/float-core/src/command_bus.rs:673`
   `check_permission` は `ApplyMode::Propose` の場合、destructive 判定と確認要求判定の**手前で** `Ok(())` を返す。
   つまり propose 段階の draft は「権限的に通った」ことを意味しない。
2. `crates/float-engine/src/service.rs:433-447`
   `apply_batch` は `bus.apply_batch(propose)` → `compile_reusing(draft.project(), …, live pool)` →
   `bus.commit_draft(execute)` の順で実行する。実 permission 判定は 3 番目である。
3. `crates/float-engine/src/graph.rs:461-539`（修正前）
   `pool.adopt` は現在レンダリング中のグラフが保持する `Arc<RtPluginProcessor>` をそのまま返し、
   その直後に「project が名前を挙げていないパラメータを default へ戻すループ」と
   「project のパラメータを適用するループ」が `set_parameter_rt` を呼ぶ。built-in processor は内部可変なので
   この書き込みは即座に可聴となる。
4. `crates/float-engine/src/graph.rs:1032-1048`（修正前）
   `builtin_processor_pool` は publish 済みグラフの built-in processor を `Arc::clone` して渡すだけで、
   その processor が現在どの値を保持しているかという情報を持たない。

したがって「構造コマンド + パラメータ変更」の混合 batch では、確認拒否・コンパイル失敗のどちらでも
未コミットのパラメータが live processor に残る。`undo` / `redo` は permission を先に評価するため権限面は無事だが、
コンパイル失敗の経路は同じ欠陥を共有していた。

## 再現

`crates/float-engine/tests/playback_phase0.rs::a_rejected_batch_does_not_reach_the_live_effect`

reverb（`mix = 1.0`）を挿したトラックでバーストを再生し、テールだけが残る状態にしてから、
`SetEffectParam(mix = 0.0)` と構造コマンドを 1 つ含む batch を投げる。3 通りを比較する。

- `Attempt::None`（対照）: 何もしない。
- `Attempt::Unconfirmed`: `require_confirmation_for = [InsertEffect]`、`confirmed = false` →
  `CommandError::ConfirmationRequired` で拒否。
- `Attempt::Uncompilable`: 再生可能メディアに存在しない `MediaId` を使う `AddClip` →
  `GraphCompileError::MissingMedia` でコンパイル失敗。

いずれの拒否ケースでも revision は増えず `graph_swaps == 0` のままである（プロジェクト状態は atomic）。
それでも修正前は出力ブロックが対照と一致しなかった。

```
assertion `left == right` failed: the unconfirmed parameter reached the live processor
  left:  [-1.26e-4, 8.73e-5, -8.41e-5, …]   # 拒否後: reverb の wet が消えた
  right: [-1.87e-2, 1.29e-2, -1.24e-2, …]   # 対照: テールが残っている
```

RMS でおよそ 148 倍の差。`Attempt::Uncompilable` も単独で同じ失敗を再現した
（検証のため一時的に他方のアサートを外して確認し、確認後に戻した）。

## 修正

`crates/float-engine/src/graph.rs`、`runtime.rs`、`service.rs`。

- `CompiledGraph::builtin_processor_pool(&self, live_project: &Project)` に変更。
  pool の各エントリへ「その processor が現在保持しているパラメータ」= commit 済み project の
  `effect.params()` を記録する。予測できない場合は `None` にする。
  - `state_ref` を持つ effect（state blob がパラメータの正）
  - 有効な plugin automation lane に駆動されている effect（RT が値をずらしている）
- `BuiltinProcessorPool::adopt` に `params` 引数を追加。plugin id と sample rate に加えて
  **記録済みパラメータがコンパイル対象のパラメータと完全一致する場合のみ**再利用を許可する。
- `compile_reusing` は、コンパイル対象の project 側で automation lane に駆動されている effect も adopt しない
  （新規に追加された lane は `graph.rs:606` で `points[0].value` を書き込むため）。
- adopt 時の「未指定パラメータを default へ戻すループ」を削除した。パラメータ一致が前提になったため、
  未指定パラメータの集合は前回と同一であり、そのループは定義上 no-op になる。
  プリセット読み込みの undo などパラメータが変わるケースは adopt 自体が拒否され、default から作り直される。
- `EngineService` の 4 か所（`apply_batch` × 2、`undo`、`redo`）は commit 済み project を pool へ渡す。
  commit 後のフォールバック経路だけは commit 済み project が「到達すべき状態」かつ「書き込みが許可された状態」
  なので、そこは従来どおり書き込みが起きる（コメントで明示）。

### 設計上の比較（採用しなかった案）

- **permission 判定を compile より前へ前倒しする**（`check_permission` の事前実行、または `undo`/`redo` と同じ
  `bus.clone()` → `apply_batch(execute)` → compile パターン）。権限拒否は塞げるが、親が併せて挙げた
  **コンパイル失敗**の経路が残り、`undo` / `redo` も救えない。十分ではないと判断した。
- **compile 時の書き込みを publish まで遅延する**。全ケースを塞ぎテール保持も完全だが、`CompiledGraph` へ
  遅延書き込みリストを持たせる必要があり、`plugin_parameter_invalid` 警告の判定時期も動く。最小ではない。
- 副作用を commit 後へ単に移す、permission を迂回する、機能を無効化する、テストを緩める——いずれも行っていない。

### 代償

構造編集と同じ batch で同じ effect のパラメータを変えた場合、その effect のテール（reverb tail、delay line、
detector state）は失われる。パラメータのみの batch は元から compile を経由しない高速経路であり、
構造編集のみの batch（0075001 が守りたかったケース）も従来どおりテールを保つ。
`structural_rebuild_preserves_existing_effect_tails` は変更なしで通っている。

新しい unsafe、ロック、RT 側の割り当ては追加していない。pool 構築時の `BTreeMap` clone は非 RT の
コントロールスレッドのみで発生する。

## テスト

| コマンド | 結果 |
| --- | --- |
| `cargo test -p float-engine --test playback_phase0` | ok（65 passed / 2 ignored） |
| `cargo test -p float-engine` | ok（全 13 テストバイナリ、失敗 0） |
| `cargo clippy -p float-engine --all-targets -- -D warnings` | warning 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | warning 0 |
| `cargo fmt --all -- --check` | 差分なし |

追加した回帰テストは `a_rejected_batch_does_not_reach_the_live_effect` の 1 本
（権限拒否・コンパイル失敗の 2 ケースを含む）。

未実行:

- `cargo test --workspace` と `apps/desktop` の `npm test` / `npm run build`（重いフルリポジトリ確認は親が担当）。
  本変更は `float-engine` 内に閉じており、変更した公開 API（`CompiledGraph::builtin_processor_pool`、
  `EngineRuntime::builtin_processor_pool`）の呼び出し元は `crates/float-engine/src/service.rs` のみ。
- Miri gate（`basedrop_adoption_gate`）。unsafe も共有メモリの意味論も変えていないため対象外と判断した。
- 実機での聴取確認。テストは RT コールバックの出力ブロックをビット単位で比較している。

## 変更ファイル

| ファイル | 変更概要 |
| --- | --- |
| `crates/float-engine/src/graph.rs` | pool へ live パラメータを記録、adopt の一致条件を追加、automation 駆動の effect を除外、default 戻しループを削除 |
| `crates/float-engine/src/runtime.rs` | `builtin_processor_pool` が commit 済み project を受け取る |
| `crates/float-engine/src/service.rs` | 4 か所の pool 構築に commit 済み project を渡す |
| `crates/float-engine/tests/playback_phase0.rs` | 回帰テスト追加 |

## 次の担当者へ

- `apply_batch` が propose → compile → commit の順である事実自体は残っている。今回の修正は
  「compile は live audio を変えない」という不変条件でこれを安全にしたものであり、順序を変えたわけではない。
  compile 中に live processor へ書き込む新しい経路を追加する場合は、この不変条件を壊さないこと。
- automation lane に駆動されている built-in effect は構造編集のたびに再インスタンス化される。
  テール保持をそこまで広げたい場合は、上で却下した「publish までの書き込み遅延」が次の候補になる。
