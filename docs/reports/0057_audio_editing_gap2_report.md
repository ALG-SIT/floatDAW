# 0057: オーディオ編集ギャップ解消第2弾 実装レポート

## 結果

ピッチシフト、オーディオクリップのコンソリデート、オーディオクリップのループを実装した。Command、取り消し（undo）、差分（diff）、永続化（persistence）、MCP スキーマ、リアルタイム（RT）グラフ、コンテンツアドレス方式（CAS）、Tauri ACL、デスクトップ UI、波形表示まで接続した。以下の Rust/デスクトップ検証は、この実装時点ですべて成功した。

## 設計判断

### ピッチシフト

- `SetClipPitch { clip, semitones }` を追加した。小数の semitone で cents を表現し、Core で有限値かつ `-24.0..=24.0` を検証する。
- DSP の合成順は `windowed-sinc resample → WSOLA で元ソース長へ復元 → 既存 stretch` とした。ピッチ段の出力時間は入力と同じになるため、最終的な時間長は stretch だけで決まり、音程は pitch だけで決まる。
- リサンプラは線形補間ではなく、32-tap Hann-windowed sinc を採用した。上下変換時の imaging/aliasing を線形補間より抑えられる。処理は graph compile 時に限られるため、RT の処理負荷は増えない。
- pitch/stretch 済みの PCM は immutable な `Arc<Vec<f32>>` として `CompiledClip` に保持する。RT callback はバッファ参照、fade/gain、加算だけを行い、解析・メモリ確保・lock・I/O は行わない。
- 48 kHz、440 Hz、+12 semitones のテストで、長さ 48,000 frames を維持し、880 Hz（許容差 ±3 Hz）を確認した。

### コンソリデート

- Tauri の `consolidate_clips` は、同一トラック上の選択オーディオクリップだけを受け付ける。選択範囲は既存の `GraphCompiler::render_project` / `render_offline_block` 経路で stereo f32 WAV にレンダリングする。
- レンダリング用の snapshot は、選択クリップだけを持つ一時トラックで構成する。一時トラックは unity gain、center pan、effect なし、automation なしとする。そのため、クリップの gain/fade/stretch/pitch/reverse/mute/loop は焼き込まれ、トラックの effect/gain/pan/send は焼き込まれない。
- WAV は `MediaImportService` に渡し、既存の BLAKE3 CAS original/proxy 経路で登録する。確定操作は `AddMediaAsset + AddClip + DeleteClip×n` の1つの Batch である。undo を1回行うと、project snapshot が完全に復元される。
- gain と reverse を設定した既知の WAV で、コンソリデート前後の全 stereo sample が `1e-6` 以内で一致することを確認した。undo 後に元のクリップ ID と元の波形が完全に復元されることもテストした。

### クリップループ

- `SetClipLoop { clip, looped }` と永続化フィールドを追加した。旧 project JSON は `#[serde(default)]` により `false` として読み込むため、project schema version は 2 のまま維持した。
- `CompiledClip` は timeline extent を先に検査する。ループが有効なときだけ、precompiled/native source の frame index を source pass 長で modulo する。reverse は各 source pass の内部で適用する。
- ループ有効時の右端 `TrimClip` は source range を変えず、extent だけを変える。そのため source pass より長く伸ばせる。左端 trim と非ループ時の trim は、既存の非破壊な source-range 規則を維持する。
- デスクトップの波形は、source pass の幅ごとに peak 波形を繰り返し、各境界に半透明の縦線を描画する。
- pitch/stretch 済みの source を含む modulo 再生と、RT のメモリ確保回数 0 をテストした。

## Command / スキーマ / 互換性

- `CommandKind`、`COMMAND_KINDS`、serde envelope、公開 JSON スキーマ、validate/apply/diff/history を `SetClipPitch` と `SetClipLoop` まで通した。
- MCP の `COMMAND_SCHEMA_VERSION` を 5 から 6 に更新した。
- audio content の `pitch_semitones` と `looped` は serde default を持つ。そのため、旧 schema v2 の project をそのまま読み込める。旧 JSON の default 復元テストを追加した。
- Tauri の `consolidate_clips` は、handler、`EXPECTED_COMMANDS`、permissions TOML、`capabilities/main.json` を同期した。

## UI

- Clip inspector に、semitone の数値入力（-24〜24、刻み 0.01）、Apply pitch ボタン、Loop source トグルを追加した。
- timeline の context menu に Consolidate を追加した。同一トラックのオーディオを選択しているときだけ有効になる。
- 英語、日本語、ドイツ語、韓国語の表示文言を追加した。

## 主な変更ファイル

- Core/DSP: `crates/float-core/src/clip.rs`, `crates/float-core/src/command.rs`, `crates/float-dsp/src/lib.rs`
- Engine/media: `crates/float-engine/src/graph.rs`, `crates/float-engine/src/service.rs`, `crates/float-media/src/lib.rs`
- MCP: `crates/float-tools/src/schema.rs`, `crates/float-tools/tests/tool_api.rs`
- デスクトップ backend: `apps/desktop/src-tauri/src/facade.rs`, `commands.rs`, `lib.rs`, ACL/capability ファイル
- デスクトップ frontend: `apps/desktop/src/App.tsx`, `Timeline.tsx`, `WebGL2Renderer.ts`, `types.ts`, locale ファイル
- テスト: `crates/float-core/tests/audio_editing_gap2.rs`, `crates/float-engine/tests/playback_phase0.rs`, `apps/desktop/src-tauri/tests/facade_flow.rs`

## 検証結果

実装時点（0057）の結果である。

- `cargo build`: 成功
- `cargo clippy --workspace -- -D warnings`: 成功
- `cargo fmt --check`: 成功
- `cargo test`: 成功（既存の明示的な ignored の adoption/release gate を除く）
- `apps/desktop: npx tsc -b`: 成功
- `apps/desktop: npm run build`: 成功（Vite、39 modules）
- `apps/desktop: npx vitest run`: 成功（13 files、49 tests）
- `apps/desktop/src-tauri/tests/capability_lint.rs`: 成功
- RT feature テスト: メモリ確保違反 0

実行環境が local Unix socket と loopback bind を禁止する場合に限り、既存の bridge/HTTP E2E は `PermissionDenied` を明示して早期終了する。bind が可能な環境では、従来どおり本体のアサーションをすべて実行する。

## 残課題

- MIDI のコンソリデートは対象外であり、将来課題とする。
- MIDI クリップのループも今回は公開していない。オーディオクリップのループを必須範囲として実装した。MIDI ノードイベントの反復生成と note-off の境界規則は、別途設計が必要である。
- 事前計算は graph compile と同期している。キャンセル可能なオフラインレンダー（解析、書き出し）では、ソースのコピー、sinc リサンプル、WSOLA の途中で停止し、途中までの PCM はキャッシュに登録しない。そのため、停止した解析（`render_visual`）や書き出しは共有キャッシュを温めず、同じクリップは次のライブ用 graph compile または次のオフラインレンダーで最初から計算し直す。編集 commit 時のライブ用 graph compile は従来どおり中断できない。非常に長い素材に対する進捗表示と、バックグラウンドでの事前計算は、将来の UX 改善候補である。
