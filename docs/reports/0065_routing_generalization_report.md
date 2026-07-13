# 0065 ルーティング一般化 実装レポート

## 使用モデル

- GPT-5 Codex

## 実装結果

### Bus→Bus 多段センド

- `UpsertSend` の送信元を Audio/MIDI/Bus、送信先を Bus として検証するよう一般化した。
- コマンド適用前の検証で、更新後の仮想ルートについて destination から source へ到達可能かを探索する。自己ループおよび A→B→A を含む循環は `CommandError::RoutingViolation` で拒否する。
- `GraphCompiler` で有効な Bus→Bus 辺の入次数を計算し、元のトラック順を同順位の安定順として Kahn 法で Bus 処理順を確定する。永続データがコマンド検証を迂回して循環している場合は `GraphCompileError::RoutingCycle` とする。
- RT レンダリングでは Bus をトポロジカル順に1台ずつ、入力合算→processors→mix→スクラッチ保存まで完結させる。これにより前段 Bus の出力を後段 Bus が同一ブロックで参照できる。

### pre/post fader センド

- `SendRoute` と `UpsertSend` に `pre_fader: bool` を追加した。`#[serde(default)]` により省略時は `false`（従来の post-fader）となる。
- 0061 の事前確保 post-fader スクラッチ設計を拡張し、各トラック×4096 frames の pre-fader ステレオスクラッチもコンパイル時に確保した。
- Audio/MIDI/Bus の processors 出力を pre-fader スクラッチへ保存してから、同じ値へ gain/pan/mute/solo とメーター処理を1回だけ適用し post-fader スクラッチへ保存する。pre-fader センドは前者、post-fader センドは後者を読むため、processors の二重レンダリングとRT allocationは発生しない。
- retained CLAP / sandbox 経路も process 後・mix 前に pre-fader 値を保存する同一データフローへ統一した。
- Desktop facade の `DesktopStateView.sends` にルート全体を公開し、`pre_fader` をスナップショットから参照可能にした。`apps/desktop/src/` は変更していない。

### スキーマ移行

- project schema を 2 から 3 に更新した。schema 1/2 は読み込み対象として維持し、欠落した `pre_fader` を serde default で `false` へ移行する。
- 旧manifestからロードしたプロジェクトは現行schemaへ正規化されるため、ロード後メタデータ検証は `SCHEMA_VERSION` と比較するようにした。
- MCP command schema version を 6 から 7 に更新した。

## 追加した検証

- 物理トラック順を `BusB, Track, BusA` とした Track→BusA→BusB の音声パステスト。トポロジカル順で source 0.5 + BusA 0.25 + BusB 0.25 = 1.0 になることを左右chで厳密比較した。
- 同じテストのレンダーを `assert_no_alloc` で囲み、RTコールバック相当経路の allocation 0 を確認した。
- post-fader 0.75、pre-fader 1.0 となるフェーダータップ位置の数値テスト、および source mute 時も pre-fader return が 0.5 となるミュート前タップの数値テスト。
- A→B が存在するプロジェクトへの B→A `UpsertSend` がコマンド検証時に `RoutingViolation` となるテスト。
- `UpsertSend` JSONで `pre_fader` を省略すると `false` になるserde互換テスト。
- schema 2のsendから `pre_fader` を除いた旧JSONが、現行プロジェクトと等価に復元され、send gainのf64ビット列も一致する回帰テスト。
- 0061の既存send、Bus chain、Master、allocation回帰テストを含む全workspaceテスト。

## 変更ファイル

- `crates/float-core/src/project.rs`
- `crates/float-core/src/command.rs`
- `crates/float-core/tests/command_bus_properties.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-persist/src/schema.rs`
- `crates/float-persist/src/lib.rs`
- `crates/float-persist/tests/persistence.rs`
- `crates/float-tools/src/schema.rs`
- `crates/float-tools/tests/tool_api.rs`
- `apps/desktop/src-tauri/src/facade.rs`
- `docs/reports/0065_routing_generalization_report.md`

## 検証結果

- `cargo build`: PASS
- `cargo clippy --workspace -- -D warnings`: PASS
- `cargo fmt --check`: PASS
- `cargo test`: PASS（`float-engine` playback 48 passed / 2 ignored、新規0065テストを含む）
- `git diff --check -- crates/float-core crates/float-engine crates/float-persist crates/float-tools apps/desktop/src-tauri/src/facade.rs`: PASS

## 残課題

- 本タスク範囲の残課題なし。
- UI編集は対象外であり、facade露出のみ実施した。

## 作業ツリー要約

最終確認時の `git status --short` では、本タスクの11コード/テストファイルと本レポートが未コミットである。加えて、並行タスクによる `apps/desktop/src/` の変更、0062レポート、開始前から存在した docs/tasks・tmp の未追跡ファイルがある。これら対象外ファイルは変更・削除していない。

`git diff --stat` 全体は、並行タスクを含め 22 files changed, 978 insertions(+), 119 deletions(-)。本タスク対象だけでは 11 files changed, 413 insertions(+), 104 deletions(-)（未追跡の本レポートを除く）。

git commit / push は行っていない。
