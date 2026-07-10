# 0047: パラメータのリアルタイムプレビューとコミット時ポップノイズの解消

0046 (docs/reports/0046_waveform_param_dropout_report.md) で構造非変更コマンドのグラフ再コンパイル回避 (atomic更新 + 5msランプ) を実装済み。しかし実機で以下が残っている。

## 症状 (ユーザー実機報告)

1. ノブをドラッグしている間は音は問題ないが (=音声には未反映のまま)、**離して確定した瞬間に「プツプツ」というノイズ**が乗る。
2. 音量・パンの変化は**ノブの動きに合わせてリアルタイムに再生へ反映されるべき**だが、現状は pointer-up まで音が変わらない。

原因の構造: 現UIはドラッグ中 React ローカル state のみ更新し、pointer-up で一度だけ `set_track_param` を commit する。音声側はドラッグ開始前の値から確定値へ一気に変化するため、5msランプでも大きなデルタでは可聴アーティファクトになる。ドラッグ中の連続反映が無いことと、確定時の段差は同じ問題の両面。

## Part 1: リアルタイムプレビュー経路 (`preview_track_param`)

### バックエンド

- Tauri command `preview_track_param { track, value }` を追加する (`value` は既存 `set_track_param` と同形の volume/pan、可能なら mute/solo も)。
- 実装は 0046 の「commit後のatomic同期」と同じ書き込み先を使い、**CommandBus・diff・履歴・draft・revision を一切経由しない**。ライブ compiled graph のトラックパラメータ target atomic を直接更新するだけの軽量経路にする。
- RT側は既存のランプ機構でtargetへ滑らかに追従すること (targetのみ更新し、currentを直接書かない)。
- グラフ再コンパイル・publishを絶対に起こさないこと。
- clip gain (`set_clip_gain`) と effect param (`set_effect_param`) にも同様のプレビュー経路を用意する (effect param は既存のRT-safe processor param 経路を履歴なしで叩く形でよい)。工数が過大なら track volume/pan を必須、残りはレポートに判断を記載して次送りにしてよい。

### フロントエンド (apps/desktop/src)

- TrackHeader / Mixer の Gain・Pan ノブ/フェーダー: `onChange` (ドラッグ中) に、ローカルdraft更新に加えて **スロットリングした preview invoke** (30〜60Hz、trailing付き) を発行する。
- pointer-up の commit (既存 `set_track_param` batch) はそのまま維持。順序保証: commit 直前に pending の preview を flush し、commit 後は残存 preview を発行しない (throttleのキャンセル)。
- ホイール操作・ダブルクリックリセット・数値直接入力は従来どおり即 commit でよい (これらは既にプレビュー値=確定値なので段差が出ない)。
- ドラッグがキャンセルされた場合 (pointercancel / Escape) は、committed値へ preview を送り戻して音声を元に戻す。
- undo/redo の意味論を守る: ドラッグ1回 = 履歴1エントリ (現状維持)。preview は履歴・revision・draft に一切影響しないこと。
- ClipInspector の clip gain、Device Chain の effect param スライダーにも同じパターンを適用する (バックエンドのプレビュー経路を実装した範囲で)。

## Part 2: コミット時のプツプツの根絶 (計測必須)

1. **まず計測**: 再生継続中の callback 出力を対象に、(a) 大きなデルタ (例: -40dB→0dB、pan -1→+1) の commit、(b) preview 連打→commit、のそれぞれで隣接サンプル間の不連続 (クリック) を検出する統合テストを書く (閾値ベースの discontinuity 検出。既存の param_callback 計測ハーネスを拡張)。
2. 現在の commit 経路の atomic 同期が target/current のどちらを書いているか、ランプが実際に効いているかをテストで確認する。current を直接書く箇所があれば target 書き込みに修正する。
3. ランプ長を見直す: 大デルタでもクリックが出ない長さ (例: 10〜20ms、線形 per-sample) に調整してよい。ただし操作感を損ねないこと。数値はテストで裏取りする。
4. mute/solo の即時切替は仕様として維持してよいが、可能なら同じ短いランプでデクリックする。
5. 修正後、(a)(b) の両ケースで不連続ゼロ・xrunゼロ・graph_swapsゼロを検証するテストを残す。

## 制約

- RTスレッド: ロック・アロケーション・I/O・syscall 禁止を維持。
- preview 経路はUIの busy 状態・全状態リロードを発生させないこと (0045のtransport軽量化と同様)。
- 既存のコマンド/diff/undo/draft体系・APIの後方互換を維持。
- cargo fmt/check/clippy、既存テスト、tsc/vitest/`npm run build` 全通し。preview スロットリングやflush順序などフロントの純粋ロジックには単体テストを追加する。

## 完了時の作業

- レポートを **docs/reports/0047_realtime_param_preview_report.md** に保存: 計測値 (修正前後の不連続検出結果)、実装内容、設計判断 (ランプ長の根拠含む)、既知の制限、テスト結果。
