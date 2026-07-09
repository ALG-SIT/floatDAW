# ステータス: 達成

Task 0031 の核である AUv2 AudioComponent effect の発見、instantiate、基本 block render、`PluginBackend` 統合、sandbox child 実行経路を実装した。検証環境ではシステム AU effect が見つかり、`float-au` 直実行と `float-plugin-sandbox` child 経由の render がどちらも通った。

## 受け入れマトリクス

| 条件 | 結果 | 検証 |
|---|---:|---|
| AU コンポーネント発見が動く | 達成 | `float_au::tests::scan_effects_degrades_to_empty_when_no_components_exist` |
| descriptor(type/subtype/manufacturer/name)列挙 | 達成 | `float-au::AuDescriptor` と `AuDescriptor::stable_id`; `AuBackend::scan` |
| instantiate + block render | 達成 | `float_au::tests::instantiate_and_render_first_available_effect_when_present` |
| sandbox child 内で外部 AU を実行 | 達成 | `float_plugin_sandbox::tests::au_child_instantiates_and_renders_when_system_effect_exists` |
| AU 不在環境で degrade | 達成 | scan は empty OK、render test は AU 不在なら skip |
| `BackendKind::Au` の PluginBackend 統合 | 達成 | `float_plugin::AuBackend`; `float_plugin::tests::au_backend_scan_degrades_and_invalid_instantiate_is_structured` |
| instantiate 失敗の構造化エラー | 達成 | invalid AU id は `PluginError::InstantiateFailed { reason }` |
| パラメータ列挙の最低限提供 | 達成 | AU child ready message に `AudioUnit` parameter id を `SandboxParameterInfo` として返す |
| workspace build/test/clippy/fmt | 達成 | 下記検証結果 |
| engine/ml/tools/desktop 意味層非変更 | 達成 | 実装変更は `float-au` / `float-plugin` / `float-plugin-sandbox` と workspace/report のみ |

## 追加/変更ファイル

- `crates/float-au/Cargo.toml`
- `crates/float-au/src/lib.rs`
- `crates/float-plugin/Cargo.toml`
- `crates/float-plugin/src/lib.rs`
- `crates/float-plugin-sandbox/Cargo.toml`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/src/bin/float-plugin-host.rs`
- `crates/float-plugin-sandbox/tests/sandbox.rs`
- `Cargo.toml`
- `docs/reports/0031_phase4_au_backend.md`

## 実装メモ

- `float-au` は macOS の `AudioToolbox` / `CoreFoundation` FFI を直接持つ唯一の crate。非 macOS では empty scan / unavailable stub に縮退する。
- AU discovery は `AudioComponentFindNext` + `AudioComponentGetDescription` + `AudioComponentCopyName`。
- AU render は non-interleaved f32 stereo ASBD、`kAudioUnitProperty_SetRenderCallback` の入力 callback、`AudioUnitRender` の offline block 呼び出しで実装。
- `float-plugin-sandbox` に `au:audio-component-effect` tenant を追加し、`--au-id type:subtype:manufacturer` で child 内 instantiate する。
- `float-plugin::AuBackend` は scan だけ親で行い、instantiate/render は sandbox child の共有メモリ transport に委譲する。

## 検証結果

- `cargo fmt --all --check`: PASS
- `TMPDIR=/private/tmp cargo build --workspace`: PASS
- `TMPDIR=/private/tmp cargo test --workspace`: PASS
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`: PASS

主な追加テスト:

- `float_au::tests::stable_id_roundtrips_fourcc_codes`
- `float_au::tests::scan_effects_degrades_to_empty_when_no_components_exist`
- `float_au::tests::instantiate_and_render_first_available_effect_when_present`
- `float_plugin::tests::au_backend_scan_degrades_and_invalid_instantiate_is_structured`
- `float_plugin_sandbox::tests::au_child_instantiates_and_renders_when_system_effect_exists`

## 未達・制限

- AUv3 / AVAudioUnit / app-extension hosting は未対応。
- GUI/editor hosting は未対応。
- AU parameter metadata は現時点で parameter id の列挙に留め、unit/range/default の詳細取得と実パラメータ駆動は未実装。
- AU state save/load は未実装。`AuInstance` は empty state のみ受け付ける。
- effect subtype 中心。instrument / generator / music-device 系は対象外。

## 引き継ぎ

- 次段では `AudioUnitParameterInfo` 取得、`AudioUnitSetParameter` の sandbox parameter event 適用、`kAudioUnitProperty_ClassInfo` による state blob 対応を足すと VST3 経路との差が縮まる。
- AUv3 対応を行う場合は Objective-C/AVFoundation 境界が増えるため、`float-au` 内に別 module と feature gate を置き、今回の AUv2 C ABI 経路とは分けるのが安全。
