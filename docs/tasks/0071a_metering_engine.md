# 0071a メータリング拡張 — LUFS / トゥルーピーク / GR / スペクトラム (engine + facade)

担当: Codex (gpt-5.6-sol, high) / 設計責任: Fable
前提: 0070 マージ済 HEAD。UI は別タスク 0071b。

## 目的
ミックス判断に必要な計測をエンジンに追加し facade で公開する。現状は post-fader
ピーク (peak_l/peak_r) のみ。LUFS・トゥルーピーク・ゲインリダクション・スペクトラムを足す。

## 背景 (Fable 確認済み)
- 既存: `take_track_meters() -> Vec<(TrackId,f32,f32)>` (post-fader stereo peak)、
  `TrackMeterView{peak_l,peak_r}` (facade.rs:108)、UI PeakMeter.tsx。
- graph.rs:1076 `take_track_meters`、runtime/service 経由で facade へ。

## 実装対象
1. **LUFS (master)**: ITU-R BS.1770 K-weighting による momentary(400ms)/short-term(3s)/
   integrated ラウドネスを master 出力から算出。RT では二乗和等の軽量累積のみ行い、
   重い集計は非RTで確定 (alloc 0 を RT で維持)。
2. **トゥルーピーク (master)**: 4x オーバーサンプリング相当の true-peak 推定 (dBTP)。
3. **ゲインリダクション (GR)**: 内蔵 compressor/limiter/gate が適用した GR(dB) を
   エフェクトインスタンス単位で公開 (既存内蔵FXの適用値をタップ)。
4. **スペクトラム (master)**: 固定サイズ FFT (例 2048、Hann) の magnitude を非RTで算出し
   公開 (EQ表示用)。RT ではリングにサンプルを積むだけ。重い場合は master のみに限定。
5. **facade 公開**: `MasterMeterView{ lufs_m, lufs_s, lufs_i, true_peak_db, ... }` と
   GR/スペクトラム取得 API を追加。既存 TrackMeterView は壊さない。

## 対象外 / 変更禁止
- UI (apps/desktop の React) は変更しない (facade/tauri コマンド追加は可)。0071b が担当。
- 0067/0068/0069/0070 のロジック変更。RT スレッドでの重い計算 (FFT/対数)。

## 守るべき内部契約
- RT callback は alloc 0・重演算なし (累積のみ)。集計は非RTスレッド。
- 既存 peak メータ経路と TrackMeterView を後方互換で維持。

## 受け入れ条件 (中核が閉じないと partial=失敗)
1. 既知の信号で LUFS(integrated) と true-peak が理論値近傍になる数値テスト
   (例: -20 dBFS 正弦の momentary LUFS、フルスケール近傍の true-peak)。
2. 内蔵 compressor で GR が非ゼロになり公開される数値テスト。
3. スペクトラムが既知トーンでそのビンにピークを示す数値テスト。
4. RT allocation guard 違反 0。
5. `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check &&
   cargo test` 全緑。facade 追加が MCP/schema に触れる場合は回帰更新。

## 運用ルール
- cargo build/clippy -D warnings/fmt --check/test を自分で実行しログ報告。
- 既存の未コミット変更を壊さない。無関係変更なし。commit/push/reset/clean しない。
- 新規テストファイルを作った場合その存在を報告 (git status --short 要約に必ず含める)。
- 終了時 docs/reports/0071a_metering_engine_report.md を規約形式で作成。
