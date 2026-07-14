# 0071a メータリング拡張（engine + facade）実装報告

## 使用モデル

- OpenAI Codex (GPT-5)

## 実施結果

master 出力へ BS.1770 K-weighting LUFS、4x true-peak 推定、2048-point spectrum を追加し、内蔵 compressor / limiter / gate の effect instance 単位 GR を公開した。既存 `take_track_meters()` と `TrackMeterView` は変更せず後方互換を維持した。

中核受け入れ条件はすべて閉じている。既知正弦の LUFS / true-peak、compressor GR、既知 FFT bin、RT allocation 0 の専用数値テストは 4/4 PASS。指定された workspace build / clippy / fmt / test もすべて PASS した。React UI は変更していない。

## 実施内容

### LUFS

- master の最終 post-fader stereo 出力を対象にした。
- ITU-R BS.1770 K-weighting を high-shelf + high-pass biquad として実装した。係数生成は graph compile 時、RT callback は固定係数の積和だけを実行する。
- RT は K-weighted stereo energy を 100 ms 単位で固定長 atomic ring へ発行する。callback 内で allocation、lock、対数を行わない。
- Service-side query で 100 ms energy を回収し、400 ms momentary、3 s short-term、400 ms / 100 ms hop の integrated block を算出する。
- integrated は -70 LUFS absolute gate と、absolute-gated mean の -10 LU relative gate を適用する。
- 無音または必要 window 未満は JSON-safe な -120 LUFS floor を返す。

### True peak

- RT は最新 master stereo samples を 2048-frame の固定長 atomic ring へ格納するだけとした。
- Service-side query で各 sample interval を 1/4 sample 間隔に windowed-sinc 補間し、sample peak を含む最大値を dBTP へ変換する。
- 補間、三角関数、対数は RT callback 外でのみ実行する。

### Spectrum

- 最新 2048 master frames を mono 化し、Hann window と 2048-point real FFT を Service-side query で実行する。
- DC から Nyquist まで 1025 bins の dBFS amplitude、`sample_rate`、`fft_size`、`bin_hz` を公開する。
- FFT input/output/scratch は graph compile 時に preallocate し、RT callback は raw sample ring への固定書き込みだけを行う。
- `realfft` 3.5.0 を workspace の直接依存として追加した（既存 lockfile に transitive dependency として存在していた版）。

### Gain reduction

- `RtCompressor`、`Limiter`、`NoiseGate` が既に適用する線形 reduction gain を effect ごとの atomic minimum へタップした。
- makeup gain は compressor GR に含めず、純粋な dynamics reduction を記録する。
- query 時に minimum gain を unity へ drain/resetし、非RTで正の reduction dBへ変換する。
- `GainReductionSnapshot { instance_id, gain_reduction_db }` により effect instance 単位で公開する。

### Engine / facade / Tauri 公開

- engine view:
  - `MasterMeterSnapshot { lufs_m, lufs_s, lufs_i, true_peak_db }`
  - `GainReductionSnapshot { instance_id, gain_reduction_db }`
  - `MasterSpectrumSnapshot { sample_rate, fft_size, bin_hz, magnitudes_db }`
- `CompiledGraph` → `PlaybackRuntime` → `EngineService` → `EngineServiceThread` の query 経路を追加した。
- desktop facade に `MasterMeterView`、`GainReductionView`、`MasterSpectrumView` と各 query API を追加した。
- Tauri command `query_master_meter`、`query_gain_reduction_meters`、`query_master_spectrum` を追加した。
- deny-by-default permission、main capability、capability lint expected command list を同期した。
- `apps/desktop` の React / TypeScript source は変更していない。

## RT / 非RT 境界

RT callback に追加した処理は以下のみである。

- 固定係数 biquad の積和
- stereo energy の二乗和と 100 ms counter
- preallocated atomic ring への energy / raw stereo sample 書き込み
- dynamics processor が既に求めた線形 gain の atomic minimum 更新

以下は Service-side query に限定した。

- LUFS window 集計、absolute / relative gating、対数変換
- 4x true-peak windowed-sinc interpolation と dBTP 変換
- Hann window、FFT、magnitude、dBFS 変換
- GR の線形 gain から dB への変換
- view 用 `Vec` の確保

worker-pool が master-less static graph を並列 render する経路も、RT processor が完成済み output を同じ preallocated meter capture へ渡すため計測漏れがない。

## 中核数値テスト

新規テストファイル: `crates/float-engine/tests/metering_0071a.rs`

- `known_sines_land_near_theoretical_lufs_and_true_peak`
  - 48 kHz、1 kHz、stereo、-20 dBFS sine を 4 s 入力。
  - BS.1770 理論値約 -20.25 LUFSに対し、momentary / short-term / integrated を各 ±0.15 LU で検証。
  - amplitude 0.99 の band-limited sine を、理論値約 -0.087 dBTP に対し ±0.15 dB で検証。
- `compressor_gain_reduction_is_nonzero_and_keyed_by_instance`
  - threshold -24 dB、ratio 10:1、attack 0.1 ms の built-in compressorへ full-scale stereo を入力。
  - 対象 `InstanceId` の公開 GR が 18 dB超であることと、次回 drain が 0 dBへ戻ることを検証。
- `spectrum_peaks_at_the_known_tone_bin`
  - 2048-point FFT の exact bin 64へ -6.0206 dBFS sine を入力。
  - 最大 magnitude bin が 64 と完全一致し、bin magnitude が理論値 ±0.1 dBであることを検証。
- `master_meter_rt_capture_path_allocates_zero_times`
  - graph render、K-weighting、energy/raw ring capture を `assert_no_alloc` で囲み violation 0を検証。

既存 `playback_phase0`、`export_and_metronome_tests`、graph swap / worker-pool tests を含む float-engine 全回帰でも allocation guard 違反は 0だった。

## 変更ファイル

- `Cargo.toml`
- `Cargo.lock`
- `crates/float-engine/Cargo.toml`
- `crates/float-engine/src/lib.rs`
- `crates/float-engine/src/metering.rs`（新規）
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/runtime.rs`
- `crates/float-engine/src/service.rs`
- `crates/float-engine/tests/metering_0071a.rs`（新規テストファイル）
- `crates/float-plugin/src/lib.rs`
- `crates/float-dsp/src/lib.rs`
- `apps/desktop/src-tauri/src/facade.rs`
- `apps/desktop/src-tauri/src/commands.rs`
- `apps/desktop/src-tauri/src/lib.rs`
- `apps/desktop/src-tauri/permissions/desktop-commands.toml`
- `apps/desktop/src-tauri/capabilities/main.json`
- `apps/desktop/src-tauri/tests/capability_lint.rs`
- `docs/reports/0071a_metering_engine_report.md`（新規）

## 実行コマンドと結果

- `cargo build`: PASS（workspace、dev profile）
- `cargo clippy --workspace -- -D warnings`: PASS（警告 0）
- `cargo fmt --check`: PASS
- `cargo test`: PASS（workspace 全テスト、失敗 0）
  - `metering_0071a`: 4 passed
  - `playback_phase0`: 55 passed / 2 ignored（既存 release-only measurement）
  - `basedrop_adoption_gate`: 2 passed / 1 ignored（既存 full local adoption gate）
  - `capability_lint`: 1 passed
- `cargo test -p float-engine`: PASS
- `cargo test -p float-desktop --test capability_lint`: PASS
- `git diff --check`: PASS

## 残課題

- 0071a の engine / facade 受け入れ条件に残課題なし。
- React UI wiring は 0071b の対象であり、本実装では変更していない。

## 作業ツリー運用

- 作業開始前から存在した `.floatdaw/`、`autosave/`、`manifests/`、`project.json`、`tmp/*` の未追跡ファイルには触れていない。
- 新規テストファイル `crates/float-engine/tests/metering_0071a.rs` は最終 `git status --short` 要約にも明記する。
- commit / push / reset / clean は実行していない。
