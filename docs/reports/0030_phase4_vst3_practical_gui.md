# タスク0030 Phase 4 VST3 実用化ハードニング + エディタ GUI(best-effort) 報告

日付: 2026-07-09

## ステータス

- 核1 パラメータ実用化: 達成
- 核2 preset/state 実用化: 達成
- 核3 scan/robustness: 達成
- best-effort 4 エディタ GUI: 部分達成

## 受け入れマトリクス

| 条件 | 結果 | 根拠 |
|---|---:|---|
| VST3 パラメータ列挙 + set/get 往復 | 達成 | `SandboxParameterInfo` に id/name/range/default plain を通し、VST3 子プロセスで plain -> normalized 変換。desktop に汎用 effect parameter editor を追加。 |
| VST3 component state / preset roundtrip(content-addressed) | 達成 | `Vst3Processor::state/set_state` と sandbox `save/load` IPC を維持し、既存 `StateBlobRef`/`float_persist::store_plugin_state` 経路で往復確認。 |
| scan cache / instantiate 失敗構造化エラー / ブラックリスト提案 | 達成 | VST3 bundle が directory の場合も mtime/hash cache できる `hash_path` に補正。scanner crash は `Vst3ScanError::Crashed`、instantiate は `PluginError::InstantiateFailed { reason }`。 |
| editor lifecycle API + handle 配線 | 部分達成 | `createView/getSize/onSize/attached/removed/drop(close)` を `float-vst3` -> sandbox IPC に配線。外向き API は raw pointer ではなく opaque `usize` handle。 |
| workspace/desktop 検証 | 達成 | 下記コマンド PASS。 |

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

## テスト / 検証結果

- `cargo fmt --all -- --check`: PASS
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `TMPDIR=/private/tmp cargo test --workspace`: PASS
- `TMPDIR=/private/tmp cargo build --workspace`: PASS
- `cd apps/desktop && npm test`: PASS
- `cd apps/desktop && npx tsc -b`: PASS
- `cd apps/desktop && npm run build`: PASS

追加/確認した主なテスト:

- `float_plugin::tests::vst3_mock_parameter_metadata_set_get_and_range_validation`
- `float_plugin_sandbox::tests::vst3_parameter_generalization`
- `float_plugin_sandbox::tests::vst3_dynamic_latency_pdc_resolution`
- `float_plugin_sandbox::tests::vst3_latency_clamp_surfacing`
- `float_plugin_sandbox::tests::vst3_formal_teardown_does_not_crash`
- `float_vst3::tests::sdk_backed_again_state_roundtrip_reproduces_output_when_bundle_is_configured`
- desktop `VST3 parameter editor helpers`

## GUI 到達点

達成:

- `IEditController::createView(ViewType::kEditor)` から `IPlugView` を作成。
- `getSize`, `onSize`, `attached`, `removed`, drop-time release を Rust API と sandbox IPC へ接続。
- sandbox 親 API は raw pointer ではなく `usize` native handle を受ける形に整理。
- desktop 側は VST3 effect parameter editor を追加し、スライダ/数値入力から `set_effect_param` を発行。

未達 / 研究課題:

- sandbox 子プロセス内で作成したネイティブ editor view を、Tauri webview の中へクロスプロセス合成する実表示までは未達。
- macOS では NSView の lifetime/thread affinity、Windows では HWND ownership、Linux では X11/Wayland 埋め込みの方針を個別に詰める必要がある。
- VST3 editor の UI 操作で発生する parameter edit を host project state へ逆流させる完全同期は未実装。現時点は host 側 generic parameter editor が正。

## 引き継ぎ

- 外部 VST3 は引き続き子プロセスのみ。RT callback/graph/ML/tools 意味層は変更していない。
- `.vst3` が directory bundle の場合も scan cache hash が計算できるようになった。
- desktop の parameter editor は metadata がある VST3 は instance-qualified metadata、metadata がない既存 params は fallback 表示する。
- 完全な editor embedding は、まず platform ごとの native child window 方針を ADR 化してから実装するのがよい。
