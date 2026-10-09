# 0065 ルーティングの一般化 実装レポート

## 実装の結果

### Bus → Bus の多段センド

- `UpsertSend` の送信元を Audio / MIDI / Bus に、送信先を Bus に一般化して検証するようにした。
- コマンドの適用前の検証で、更新後の仮想的なルートについて、送信先から送信元へ到達できるかを探索する。自己ループと、A → B → A を含む循環は、`CommandError::RoutingViolation` で拒否する。
- `GraphCompiler` は、有効な Bus → Bus の辺の入次数を計算する。元のトラックの順を同順位の安定した順序として、Kahn 法で Bus の処理順を確定する。永続化されたデータが、コマンドの検証を迂回して循環していた場合は、`GraphCompileError::RoutingCycle` とする。
- RT のレンダリングでは、Bus をトポロジカル順に1つずつ処理する。入力の合算、processors、mix、スクラッチの保存までを完結させる。これにより、前段の Bus の出力を、後段の Bus が同じブロックの中で参照できる。

### pre / post フェーダーのセンド

- `SendRoute` と `UpsertSend` に `pre_fader: bool` を加えた。`#[serde(default)]` により、省略時は `false`（従来のポストフェーダー）となる。
- 0061 で導入した事前確保のポストフェーダー用スクラッチの方式を広げた。各トラックの、4096 フレームのプリフェーダーのステレオのスクラッチも、コンパイル時に確保する。
- Audio / MIDI / Bus の processors の出力を、プリフェーダーのスクラッチへ保存する。そのあと、同じ値に対して gain / pan / mute / solo とメーターの処理を一度だけ適用し、ポストフェーダーのスクラッチへ保存する。プリフェーダーのセンドは前者を、ポストフェーダーのセンドは後者を読む。そのため、processors の二重レンダリングと、RT 中のメモリ確保は発生しない。
- 保持型（retained）CLAP とサンドボックスの経路も、process の後で mix の前にプリフェーダーの値を保存する、同じデータフローに統一した。
- デスクトップ facade の `DesktopStateView.sends` に、ルート全体を公開した。`pre_fader` をスナップショットから参照できる。`apps/desktop/src/` は変更していない。

### スキーマの移行

- プロジェクトのスキーマを 2 から 3 に更新した。schema 1 と 2 は読み込み対象として維持する。欠けている `pre_fader` は、serde の既定値で `false` へ移行する。
- 旧形式の manifest から読み込んだプロジェクトは、現在のスキーマへ正規化される。そのため、ロード後のメタデータの検証は `SCHEMA_VERSION` と比較する。
- MCP の command schema の version を 6 から 7 に更新した。

## 追加した検証

- 物理的なトラックの順を `BusB, Track, BusA` とした、Track → BusA → BusB の音声パスのテスト。トポロジカル順で、source 0.5 + BusA 0.25 + BusB 0.25 = 1.0 になることを、左右の ch で厳密に比較した。
- 同じテストのレンダリングを `assert_no_alloc` で囲み、RT の callback に相当する経路でメモリ確保が 0 であることを確認した。
- ポストフェーダーで 0.75、プリフェーダーで 1.0 になるフェーダーのタップ位置の数値テスト。ソースがミュートされている場合でも、プリフェーダーのリターンは 0.5 になる。ミュートより前のタップの数値テスト。
- A → B が存在するプロジェクトへ B → A の `UpsertSend` をすると、コマンドの検証のときに `RoutingViolation` になるテスト。
- `UpsertSend` の JSON で `pre_fader` を省略すると `false` になる、serde の互換テスト。
- schema 2 の send から `pre_fader` を取り除いた古い JSON が、現在のプロジェクトと等価に復元され、send gain の f64 のビット列も一致する回帰テスト。
- 0061 の既存の send、Bus chain、Master、メモリ確保の回帰テストを含む、workspace 全体のテスト。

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

## 検証の結果

実装時点（0065）の結果である。

- `cargo build`：成功
- `cargo clippy --workspace -- -D warnings`：成功
- `cargo fmt --check`：成功
- `cargo test`：成功（`float-engine` の playback は 48 件成功 / 2 件 ignored。0065 の新規テストを含む）
- `git diff --check -- crates/float-core crates/float-engine crates/float-persist crates/float-tools apps/desktop/src-tauri/src/facade.rs`：成功

## 残課題

- 本作業の範囲に残課題はない。
- UI の編集は対象外であり、facade への公開だけを行った。
