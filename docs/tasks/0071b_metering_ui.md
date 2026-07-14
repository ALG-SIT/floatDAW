# 0071b メーター UI — LUFS / トゥルーピーク / GR / スペクトラム表示 (UI)

担当: Antigravity (agy, Gemini) / 設計責任: Fable
前提: 0071a マージ済 (HEAD)。engine 計測と facade/tauri コマンドは実装済。

## 目的
0071a が公開した計測を UI に表示する。ミックス判断の材料を人間に提供する。

## 背景 (Fable 確認済み — 呼ぶだけ)
既存 tauri コマンド (invoke で呼ぶ):
- `query_master_meter` → `{ lufs_m, lufs_s, lufs_i, true_peak_db }` (LUFS momentary/short-term/
  integrated と dBTP)。
- `query_gain_reduction_meters` → `[{ instance_id, gain_reduction_db }]` (内蔵dynamics FXのGR)。
- `query_master_spectrum` → `{ sample_rate, fft_size, bin_hz, magnitudes... }` (master FFT)。
既存: TrackMeterView(peak_l/r) と PeakMeter.tsx。types.ts に型追加が必要。

## 実装対象 (apps/desktop/src のみ)
1. **マスターメーター**: マスター区画に LUFS(M/S/I) 数値表示 + トゥルーピーク(dBTP) 表示。
   -14 LUFS 等の目安ラインがあると良い。ポーリングは既存メータ更新ループに相乗り。
2. **GRメーター**: 内蔵 compressor/limiter/gate のデバイス表示に GR(dB) バーを追加
   (query_gain_reduction_meters の instance_id で対応付け)。
3. **EQスペクトラム**: query_master_spectrum の magnitudes を対数周波数軸・dBスケールで
   簡易表示するアナライザ (canvas か SVG)。EQ 区画かマスターに配置。重すぎない更新間隔で。
4. types.ts に対応する型を追加。i18n 文言を en/ja/ko/de へ追加。

## 対象外 / 変更禁止
- crates/ と apps/desktop/src-tauri (Rust) は変更しない (0071a で完了)。invoke で呼ぶだけ。
- 0067-0070 の領域。App.tsx の大規模分割はしない。

## 受け入れ条件
1. 再生中にマスター LUFS/トゥルーピークが数値更新される。
2. dynamics FX 使用時に GR バーが振れる。
3. スペクトラムアナライザが再生に応じて表示される。
4. `npx tsc -b && npm run build && npx vitest run` 全緑。追加ロジックに最小テスト。

## 運用ルール (重要)
- すべて絶対パスで扱う。プロジェクトルート /Volumes/FastSSD02/dev/floatAIDAW。
- tsc -b / npm run build / vitest run を実際に実行し結果(PASS/FAIL)をレポートに貼る
  (自己申告のみ不可)。未実装は正直に記載。
- crates/ と src-tauri を触らない。無関係変更なし。git commit/push/reset/clean はするな。
- 終了時 docs/reports/0071b_metering_ui_report.md を作成。
