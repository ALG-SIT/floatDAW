# タスク0030 Phase 4 VST3 実用化ハードニングとエディタ GUI（ベストエフォート） 報告

日付: 2026-07-09

## ステータス

- 中核1 パラメータの実用化: 達成
- 中核2 プリセットと状態の実用化: 達成
- 中核3 スキャンと堅牢性: 達成
- ベストエフォートの4つのエディタ GUI: 部分達成

## 受け入れマトリクス

| 条件 | 結果 | 根拠 |
|---|---:|---|
| VST3 のパラメータ列挙と set / get の往復 | 達成 | `SandboxParameterInfo` に id、name、range、default の plain 値を通す。VST3 子プロセスで plain から normalized への変換を行う。デスクトップに汎用のエフェクトパラメータエディタを追加した。 |
| VST3 の component state とプリセットの往復（content-addressed） | 達成 | `Vst3Processor::state` / `set_state` と sandbox の `save` / `load` IPC を維持する。既存の `StateBlobRef` / `float_persist::store_plugin_state` の経路で往復を確認した。 |
| スキャンキャッシュ、instantiate 失敗の構造化エラー、ブラックリスト提案 | 達成 | VST3 のバンドルがディレクトリの場合も mtime / hash によるキャッシュができるよう、`hash_path` を補正した。スキャナのクラッシュは `Vst3ScanError::Crashed`、instantiate の失敗は `PluginError::InstantiateFailed { reason }` で表す。 |
| エディタのライフサイクル API とハンドルの配線 | 部分達成 | `createView` / `getSize` / `onSize` / `attached` / `removed` / drop（close）を `float-vst3` から sandbox の IPC へ配線した。外向き API は生ポインタではなく、不透明な（opaque）`usize` のハンドルを使う。 |
| workspace とデスクトップの検証 | 達成 | 下記のコマンドが合格する。 |

## 変更ファイル

- `crates/float-vst3/src/lib.rs`
- `crates/float-vst3/src/bridge.cpp`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/Cargo.toml`
- `crates/float-plugin/src/lib.rs`
- `crates/float-plugin/Cargo.toml`
- `apps/desktop/src/App.tsx`
- `apps/desktop/src/App.test.tsx`
- `apps/desktop/src/styles.css`
- `apps/desktop/src/types.ts`
- `Cargo.lock`

## テストと検証結果

- `cargo fmt --all -- --check`：合格
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`：合格
- `TMPDIR=/private/tmp cargo test --workspace`：合格
- `TMPDIR=/private/tmp cargo build --workspace`：合格
- `cd apps/desktop && npm test`：合格
- `cd apps/desktop && npx tsc -b`：合格
- `cd apps/desktop && npm run build`：合格

追加・確認した主なテスト:

- `float_plugin::tests::vst3_mock_parameter_metadata_set_get_and_range_validation`
- `float_plugin_sandbox::tests::vst3_parameter_generalization`
- `float_plugin_sandbox::tests::vst3_dynamic_latency_pdc_resolution`
- `float_plugin_sandbox::tests::vst3_latency_clamp_surfacing`
- `float_plugin_sandbox::tests::vst3_formal_teardown_does_not_crash`
- `float_vst3::tests::sdk_backed_again_state_roundtrip_reproduces_output_when_bundle_is_configured`
- デスクトップの `VST3 parameter editor helpers`

## GUI の到達点

達成:

- `IEditController::createView(ViewType::kEditor)` から `IPlugView` を作成する。
- `getSize`、`onSize`、`attached`、`removed`、drop 時の解放を、Rust API と sandbox の IPC へ接続する。
- sandbox の親 API は生ポインタではなく、`usize` のネイティブハンドルを受け取る形に整理した。
- デスクトップ側では VST3 のエフェクトパラメータエディタを追加した。スライダと数値入力から `set_effect_param` を発行する。

未達と研究課題:

- sandbox の子プロセス内で作成したネイティブのエディタビューを、Tauri の webview の中へプロセス間で合成して実際に表示するところまでは未達である。
- macOS では NSView のライフタイムとスレッドの親和性（thread affinity）、Windows では HWND の所有権、Linux では X11 / Wayland への埋め込みの方針を、それぞれ個別に詰める必要がある。
- VST3 エディタの UI 操作で発生したパラメータ編集を、ホストのプロジェクト状態へ戻す完全な同期は未実装である。現時点では、ホスト側の汎用パラメータエディタを正とする。

## 引き継ぎ

- 外部の VST3 は引き続き子プロセスだけで動かす。RT のコールバック、グラフ、ML、tools の意味層は変更していない。
- `.vst3` がディレクトリのバンドルの場合も、スキャンキャッシュのハッシュを計算できるようになった。
- デスクトップのパラメータエディタは、メタデータがある VST3 にはインスタンス修飾付きのメタデータを使う。メタデータがない既存のパラメータはフォールバックで表示する。
- エディタの完全な埋め込みは、まずプラットフォームごとのネイティブな子ウィンドウの方針を ADR に定めてから実装するのがよい。
