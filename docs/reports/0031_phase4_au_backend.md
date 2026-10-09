# ステータス: 達成

タスク0031の中核である AUv2 AudioComponent エフェクトの発見、instantiate、基本的なブロックのレンダリング、`PluginBackend` への統合、sandbox の child での実行経路を実装した。検証環境ではシステムの AU エフェクトが見つかり、`float-au` の直接実行と、`float-plugin-sandbox` の child 経由のレンダリングの両方が合格した。

## 受け入れマトリクス

| 条件 | 結果 | 検証 |
|---|---:|---|
| AU コンポーネントの発見が動く | 達成 | `float_au::tests::scan_effects_degrades_to_empty_when_no_components_exist` |
| descriptor（type / subtype / manufacturer / name）の列挙 | 達成 | `float-au::AuDescriptor` と `AuDescriptor::stable_id`; `AuBackend::scan` |
| instantiate とブロックのレンダリング | 達成 | `float_au::tests::instantiate_and_render_first_available_effect_when_present` |
| sandbox の child 内で外部の AU を実行する | 達成 | `float_plugin_sandbox::tests::au_child_instantiates_and_renders_when_system_effect_exists` |
| AU が存在しない環境で縮退する | 達成 | scan は空の結果を返して成功する。レンダリングのテストは、AU が存在しなければスキップする。 |
| `BackendKind::Au` の `PluginBackend` への統合 | 達成 | `float_plugin::AuBackend`; `float_plugin::tests::au_backend_scan_degrades_and_invalid_instantiate_is_structured` |
| instantiate 失敗の構造化エラー | 達成 | 不正な AU の id は `PluginError::InstantiateFailed { reason }` を返す |
| パラメータ列挙の最低限の提供 | 達成 | AU の child が ready メッセージで、`AudioUnit` のパラメータ id を `SandboxParameterInfo` として返す |
| workspace の build / test / clippy / fmt | 達成 | 下記の検証結果 |
| engine / ml / tools / desktop の意味層を変更していない | 達成 | 実装の変更は `float-au` / `float-plugin` / `float-plugin-sandbox` と、workspace とレポートだけである |

## 追加・変更ファイル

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

## 実装の要点

- `float-au` は macOS の `AudioToolbox` と `CoreFoundation` の FFI を直接持つ唯一の crate である。macOS 以外では、空の scan と利用不可のスタブに縮退する。
- AU の探索には `AudioComponentFindNext`、`AudioComponentGetDescription`、`AudioComponentCopyName` を使う。
- AU のレンダリングは、non-interleaved の f32 ステレオ ASBD、`kAudioUnitProperty_SetRenderCallback` による入力コールバック、`AudioUnitRender` によるオフラインのブロック呼び出しで実装する。
- `float-plugin-sandbox` に `au:audio-component-effect` のテナントを追加した。`--au-id type:subtype:manufacturer` を指定すると、child 内で instantiate する。
- `float-plugin::AuBackend` は scan だけを親で行う。instantiate と render は、共有メモリの transport を通じて sandbox の child に委譲する。

## 検証結果

- `cargo fmt --all --check`：合格
- `TMPDIR=/private/tmp cargo build --workspace`：合格
- `TMPDIR=/private/tmp cargo test --workspace`：合格
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`：合格

主な追加テスト:

- `float_au::tests::stable_id_roundtrips_fourcc_codes`
- `float_au::tests::scan_effects_degrades_to_empty_when_no_components_exist`
- `float_au::tests::instantiate_and_render_first_available_effect_when_present`
- `float_plugin::tests::au_backend_scan_degrades_and_invalid_instantiate_is_structured`
- `float_plugin_sandbox::tests::au_child_instantiates_and_renders_when_system_effect_exists`

## 未達と制限

- AUv3、AVAudioUnit、app-extension のホスティングは未対応である。
- GUI とエディタのホスティングは未対応である。
- AU のパラメータのメタデータは、現時点ではパラメータ id の列挙にとどめる。unit、range、default の詳細の取得と、実パラメータの駆動は未実装である。
- AU の state の保存と読み込みは未実装である。`AuInstance` は空の state だけを受け付ける。
- 対象はエフェクトの subtype が中心である。instrument、generator、music-device 系は対象外。

## 引き継ぎ

- 次の段階では、`AudioUnitParameterInfo` の取得、`AudioUnitSetParameter` による sandbox のパラメータイベントの適用、`kAudioUnitProperty_ClassInfo` による state blob への対応を追加する。これにより VST3 の経路との差が縮まる。
- AUv3 に対応する場合は Objective-C / AVFoundation との境界が増えるため、`float-au` 内に別の module と feature gate を置き、今回の AUv2 の C ABI 経路とは分けるのが安全である。
