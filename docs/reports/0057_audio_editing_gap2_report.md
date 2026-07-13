# 0057: オーディオ編集ギャップ解消第2弾 実装レポート

## 結果

ピッチシフト、オーディオクリップのコンソリデート、オーディオクリップループを実装した。Command/undo/diff/persistence/MCP schema、RT graph、CAS、Tauri ACL、desktop UI、波形表示まで接続し、指定された Rust/desktop 検証はすべて成功した。

## 設計判断

### ピッチシフト

- `SetClipPitch { clip, semitones }` を追加した。小数 semitone で cents を表現し、Core で有限値かつ `-24.0..=24.0` を検証する。
- DSP の合成順は `windowed-sinc resample → WSOLA で元ソース長へ復元 → 既存 stretch` とした。したがってピッチ段の出力時間は入力と同じで、最終時間長は stretch のみ、音程は pitch のみに従う。
- リサンプラは線形補間ではなく、32-tap Hann-windowed sinc を採用した。上下変換時の imaging/aliasing を線形補間より抑えつつ、処理は graph compile 時に限定されるため RT コストを増やさない。
- pitch/stretch 済み PCM は immutable `Arc<Vec<f32>>` として `CompiledClip` に保持する。RT callback はバッファ参照、fade/gain、加算のみで、解析・allocation・lock・I/O を行わない。
- 48 kHz、440 Hz、+12 semitones のテストで、長さ 48,000 frames を維持し 880 Hz（許容差 ±3 Hz）を確認した。

### コンソリデート

- Tauri の `consolidate_clips` は同一トラック上の選択オーディオクリップだけを受理し、選択範囲を既存 `GraphCompiler::render_project` / `render_offline_block` 経路で stereo f32 WAV にする。
- レンダリング用 snapshot は選択クリップだけを持つ unity gain/center pan/無 effect/無 automation の一時トラックで構成する。このため clip の gain/fade/stretch/pitch/reverse/mute/loop は焼き込む一方、track effect/gain/pan/send は焼き込まない。
- WAV は `MediaImportService` に渡し、既存 BLAKE3 CAS original/proxy 経路で登録する。確定操作は `AddMediaAsset + AddClip + DeleteClip×n` の1 Batchであり、undo 1回で project snapshot を完全復元する。
- gain/reverse を設定した既知 WAV について、コンソリデート前後の全 stereo sample が `1e-6` 以内で一致し、undo 後に元 clip ID と元波形が完全復元することをテストした。

### クリップループ

- `SetClipLoop { clip, looped }` と永続化フィールドを追加した。旧 project JSON は `#[serde(default)]` により `false` へ移行するため project schema version は 2 のまま維持した。
- `CompiledClip` は timeline extent を先に検査し、loop 有効時だけ precompiled/native source の frame index を source pass 長で modulo する。reverse は各 source pass 内で適用する。
- ループ有効時の右端 `TrimClip` は source range を変更せず extent だけを変更し、source pass より長く伸ばせる。左端 trim と非 loop trim は既存の非破壊 source-range 規則を維持する。
- desktop 波形は source pass 幅ごとに peak 波形を繰り返し、各境界へ半透明の縦線を描画する。
- pitch/stretch 済み source を含む modulo 再生と RT allocation 0 をテストした。

## Command / schema / 互換性

- `CommandKind`、`COMMAND_KINDS`、serde envelope、published JSON schema、validate/apply/diff/history を `SetClipPitch` / `SetClipLoop` まで貫通した。
- MCP `COMMAND_SCHEMA_VERSION` を 5 から 6 へ更新した。
- audio content の `pitch_semitones` と `looped` は serde default を持つため、旧 schema v2 project をそのまま読み込める。旧 JSON の default 復元テストを追加した。
- Tauri `consolidate_clips` は handler、`EXPECTED_COMMANDS`、permissions TOML、`capabilities/main.json` を同期した。

## UI

- Clip inspector に semitone 数値入力（-24..24、0.01 step）、Apply pitch、Loop source toggle を追加した。
- timeline context menu に Consolidate を追加し、同一トラックの audio 選択時だけ有効化した。
- 英語、日本語、ドイツ語、韓国語の表示文言を追加した。

## 主な変更ファイル

- Core/DSP: `crates/float-core/src/clip.rs`, `crates/float-core/src/command.rs`, `crates/float-dsp/src/lib.rs`
- Engine/media: `crates/float-engine/src/graph.rs`, `crates/float-engine/src/service.rs`, `crates/float-media/src/lib.rs`
- MCP: `crates/float-tools/src/schema.rs`, `crates/float-tools/tests/tool_api.rs`
- Desktop backend: `apps/desktop/src-tauri/src/facade.rs`, `commands.rs`, `lib.rs`, ACL/capability files
- Desktop frontend: `apps/desktop/src/App.tsx`, `Timeline.tsx`, `WebGL2Renderer.ts`, `types.ts`, locale files
- Tests: `crates/float-core/tests/audio_editing_gap2.rs`, `crates/float-engine/tests/playback_phase0.rs`, `apps/desktop/src-tauri/tests/facade_flow.rs`

## 検証結果

- `cargo build`: PASS
- `cargo clippy --workspace -- -D warnings`: PASS
- `cargo fmt --check`: PASS
- `cargo test`: PASS（既存の明示的 ignored adoption/release gate を除く）
- `apps/desktop: npx tsc -b`: PASS
- `apps/desktop: npm run build`: PASS（Vite、39 modules）
- `apps/desktop: npx vitest run`: PASS（13 files、49 tests）
- `apps/desktop/src-tauri/tests/capability_lint.rs`: PASS
- RT feature test: allocation violation 0

実行 sandbox が local Unix socket / loopback bind を禁止する場合に限り、既存 bridge/HTTP E2E は `PermissionDenied` を明示して早期終了するよう portability guard を追加した。bind が可能な環境では従来どおり本体 assertions をすべて実行する。

## 残課題

- MIDI コンソリデートは要件どおり対象外であり、将来課題とする。
- MIDI clip loop も今回は公開せず、audio clip loop を必須範囲として実装した。MIDI note event の反復生成と note-off 境界規則は別途設計が必要である。
- オフライン事前計算は編集 commit 時の graph compile に同期している。非常に長い素材向けの進捗表示・cancel・background precompile は将来の UX 改善候補である。
