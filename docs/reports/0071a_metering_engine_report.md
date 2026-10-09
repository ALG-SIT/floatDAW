# 0071a メータリング拡張（engine + facade）実装報告

## 実施結果

master の出力に、BS.1770 の K-weighting による LUFS、4 倍オーバーサンプリングによる true-peak 推定、2048 点のスペクトラムを加えた。内蔵の compressor / limiter / gate は、effect インスタンスごとの GR（ゲインリダクション）を公開する。既存の `take_track_meters()` と `TrackMeterView` は変更せず、後方互換を保った。

中核の受け入れ条件はすべて満たした。既知の正弦波の LUFS と true-peak、compressor の GR、既知の FFT ビン、RT のメモリ確保 0 を確かめる専用の数値テストは 4 件すべて合格した。指定された workspace の build / clippy / fmt / test も合格した。React のフロントエンドは変更していない。

## 実施内容

### LUFS

- master の最終のポストフェーダーのステレオ出力を対象にした。
- ITU-R BS.1770 の K-weighting を、high-shelf と high-pass の biquad として実装した。係数は graph のコンパイル時に作り、RT コールバックは固定係数の積和だけを実行する。
- RT は、K-weighted のステレオエネルギーを 100 ms 単位で、固定長の atomic リングへ発行する。コールバックの中で、メモリ確保、ロック、対数計算は行わない。
- Service 側の query で 100 ms のエネルギーを回収する。そこから 400 ms の momentary、3 s の short-term、400 ms / 100 ms ホップの integrated ブロックを計算する。
- integrated には、-70 LUFS の絶対ゲートと、絶対ゲートを通ったものの平均から -10 LU の相対ゲートを適用する。
- 無音の場合、または必要なウィンドウに満たない場合は、JSON で扱える -120 LUFS の下限値を返す。

### True peak

- RT は、最新の master のステレオサンプルを 2048 フレームの固定長の atomic リングに格納するだけにした。
- Service 側の query で、各サンプル間隔を 1/4 サンプル間隔にウィンドウ付き sinc 補間する。サンプルピークを含む最大値を dBTP へ変換する。
- 補間、三角関数、対数計算は RT コールバックの外でだけ実行する。

### スペクトラム

- 最新の 2048 master フレームをモノラルにする。Service 側の query で、Hann 窓と 2048 点の実数 FFT を実行する。
- DC から Nyquist までの 1025 ビンについて、dBFS の振幅、`sample_rate`、`fft_size`、`bin_hz` を公開する。
- FFT の入力、出力、作業領域は graph のコンパイル時に確保しておく。RT コールバックは、生サンプルのリングへの固定の書き込みだけを行う。
- `realfft` 3.5.0 を workspace の直接の依存として追加した。既存の lockfile に推移的な依存として入っていた版である。

### Gain reduction

- `RtCompressor`、`Limiter`、`NoiseGate` が既に適用している線形のリダクションゲインを、effect ごとの atomic な最小値へ記録する。
- makeup gain は compressor の GR に含めない。ダイナミクス処理による減衰だけを記録する。
- query 時に、最小ゲインを unity（1.0）へ取り出してリセットする（drain / reset）。非 RT 側で正の減衰 dB へ変換する。
- `GainReductionSnapshot { instance_id, gain_reduction_db }` によって、effect インスタンスごとに公開する。

### Engine / facade / Tauri への公開

- engine の view：
  - `MasterMeterSnapshot { lufs_m, lufs_s, lufs_i, true_peak_db }`
  - `GainReductionSnapshot { instance_id, gain_reduction_db }`
  - `MasterSpectrumSnapshot { sample_rate, fft_size, bin_hz, magnitudes_db }`
- `CompiledGraph` → `PlaybackRuntime` → `EngineService` → `EngineServiceThread` の query 経路を加えた。
- desktop facade に `MasterMeterView`、`GainReductionView`、`MasterSpectrumView` と、各 query の API を加えた。
- Tauri コマンドとして `query_master_meter`、`query_gain_reduction_meters`、`query_master_spectrum` を追加した。
- 既定で拒否する permission、main capability、capability lint の期待するコマンドの一覧を同期した。
- `apps/desktop` の React / TypeScript のソースは変更していない。

## RT と非 RT の境界

RT コールバックに加えた処理は次のものだけである。

- 固定係数の biquad の積和
- ステレオエネルギーの二乗和と 100 ms のカウンタ
- 事前に確保した atomic リングへのエネルギーと生のステレオサンプルの書き込み
- ダイナミクス処理が既に求めた線形ゲインの atomic な最小値の更新

次の処理は、Service 側の query に限定した。

- LUFS のウィンドウ集計、絶対 / 相対のゲーティング、対数変換
- 4 倍 true-peak のウィンドウ付き sinc 補間と dBTP への変換
- Hann 窓、FFT、振幅、dBFS への変換
- GR の線形ゲインから dB への変換
- view のための `Vec` の確保

ワーカープールがマスターのない静的な graph を並列にレンダリングする経路も、計測は漏れない。RT のプロセッサが完成した出力を、同じ事前確保のメータキャプチャへ渡すためである。

## 中核の数値テスト

新規のテストファイル：`crates/float-engine/tests/metering_0071a.rs`

- `known_sines_land_near_theoretical_lufs_and_true_peak`
  - 48 kHz、1 kHz、ステレオ、-20 dBFS の正弦波を 4 秒入力する。
  - BS.1770 の理論値約 -20.25 LUFS に対し、momentary / short-term / integrated を、それぞれ ±0.15 LU で検証する。
  - 振幅 0.99 の帯域制限された正弦波を、理論値約 -0.087 dBTP に対し ±0.15 dB で検証する。
- `compressor_gain_reduction_is_nonzero_and_keyed_by_instance`
  - threshold -24 dB、ratio 10:1、attack 0.1 ms の内蔵 compressor に、フルスケールのステレオを入力する。
  - 対象の `InstanceId` の公開 GR が 18 dB を超えること。次の drain で 0 dB へ戻ることを検証する。
- `spectrum_peaks_at_the_known_tone_bin`
  - 2048 点 FFT のちょうどビン 64 へ -6.0206 dBFS の正弦波を入力する。
  - 最大振幅のビンが 64 と完全に一致する。ビンの振幅が理論値の ±0.1 dB に収まることを検証する。
- `master_meter_rt_capture_path_allocates_zero_times`
  - graph のレンダリング、K-weighting、エネルギーと生サンプルのリングへのキャプチャを `assert_no_alloc` で囲み、違反が 0 であることを検証する。

既存の `playback_phase0`、`export_and_metronome_tests`、graph の swap と worker-pool のテストを含め、float-engine の全回帰でも、メモリ確保の監視（allocation guard）の違反は 0 だった。

## 変更ファイル

- `Cargo.toml`
- `Cargo.lock`
- `crates/float-engine/Cargo.toml`
- `crates/float-engine/src/lib.rs`
- `crates/float-engine/src/metering.rs`（新規）
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/runtime.rs`
- `crates/float-engine/src/service.rs`
- `crates/float-engine/tests/metering_0071a.rs`（新規）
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

- `cargo build`：合格（workspace、dev profile）
- `cargo clippy --workspace -- -D warnings`：合格（warning 0）
- `cargo fmt --check`：合格
- `cargo test`：合格（workspace 全体、失敗 0）
  - `metering_0071a`：4 passed
  - `playback_phase0`：55 passed / 2 ignored（既存のリリースビルド専用の計測）
  - `basedrop_adoption_gate`：2 passed / 1 ignored（既存の完全なローカル採用ゲート）
  - `capability_lint`：1 passed
- `cargo test -p float-engine`：合格
- `cargo test -p float-desktop --test capability_lint`：合格
- `git diff --check`：合格

## 残課題

- 0071a の engine / facade の受け入れ条件に、残課題はない。
- React UI の接続は 0071b の対象であり、この実装では変更していない。
