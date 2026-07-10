# 0044: アレンジメント不具合修正 + DAW必須のクリップ編集操作の一括実装

0043 (docs/tasks/0043_ui_overhaul_arrangement_mixer.md, docs/reports/0043_ui_overhaul_report.md) の続き。実機スクリーンショットで以下の不具合が確認された。また、一般的なDAW (Logic/Live/Cubase、OSSではopenDAW/zrythm/waveform-playlist) に存在してfloatDAWに無い基本編集操作を今回まとめて実装する。

## Part 1: 不具合修正 (最優先・必ず根本原因を特定すること)

### 1-1. 再生バー (プレイヘッド) が表示されない
- 再生中・停止中いずれもタイムライン上に再生位置の縦線が見えない。トランスポートのサンプル数値は進んでいる (例: 646,144 smp)。
- 0043のレイアウト変更 (トラックヘッダ列との2列化・スクロールコンテナ化) 後の canvas サイズ/座標計算、overlay canvas の resize 漏れ、描画順、または `clientWidth` 取得タイミングを疑うこと。WebGL2Renderer.ts / renderer.ts / Timeline.tsx を確認。
- 修正後: 停止中も現在位置に線が出ること。ズーム・スクロール・DPR変化に追従すること。

### 1-2. 波形が一部しか表示されない
- クリップは全長分あるのに、波形描画がクリップ冒頭の一部分にしか出ない (スクリーンショットではクリップ先頭〜1割程度のみ)。
- Timeline.tsx の `loadVisiblePeaks` の可視範囲→ソース範囲変換、`clipToPixels`、viewport幅 (`gl.clientWidth`) がヘッダ列導入後に正しいか、bins計算、PeakDataのキャッシュ判定を検証すること。ズーム全域 (最小〜最大) で波形がクリップ全幅に渡って描画されることを確認。

### 1-3. 横方向ズームが実質使えない
- 現状 Ctrl/Cmd+ホイールのみ。Tauri (macOS WKWebView) 環境でピンチ/ホイールが期待通り動いているか検証し、以下を追加:
  - ツールバーにズームイン/アウトボタンと「Fit」(プロジェクト全体を表示) ボタン
  - ショートカット: Cmd+= / Cmd+- (ズーム)、Shift+F または Fit ボタン (全体表示)
  - 水平スクロールバー (現在位置と表示範囲が分かるもの。openDAWの TimelineRangeSlider 相当の簡易版でよい)

## Part 2: DAW必須のクリップ編集操作 (一括実装)

参考OSSの標準パターンに合わせる。既存のコマンド体系 (`move_clip` は `track` 指定でトラック間移動可、`split_clip`、`add_clip`、`delete_clip`、`trim_clip` は実装済み) を使い、フロント主体で実装する。

### 2-1. クリップのトラック間移動
- クリップドラッグで縦方向にもレーンを移動できるようにする (`move_clip` の `track` パラメータ使用)。ドラッグ中は移動先レーンにプレビュー表示。audio↔midi の互換性はトラック kind が一致する場合のみ許可。

### 2-2. コピー / カット / ペースト / 複製
- Cmd+C / Cmd+X / Cmd+V / Cmd+D。ペーストは再生ヘッド位置、複製はクリップ直後に配置。
- Alt+ドラッグで複製移動。
- 実装はフロントのクリップボード state + `add_clip` (audioは同一 media_id を参照、midiはnotesコピー) + 必要なら `delete_clip`。新しいUUIDを割り当てること。

### 2-3. クリップ右クリックコンテキストメニュー
- Cut / Copy / Paste / Duplicate / Split at Playhead / Delete を提供。既存のS キー分割・Delete削除は維持。

### 2-4. ルーラー操作とプレイヘッド追従
- ルーラークリック/ドラッグでシーク (`transport_control` の `seek` アクションは facade.rs に実装済み: `{ action: { action: "seek", sample } }`)。
- 再生中にプレイヘッドが画面端に達したら自動で追従スクロール (トグルボタン、デフォルトON)。

### 2-5. スナップの実テンポ準拠
- Timeline.tsx の `DEFAULT_TEMPO_BPM = 120` 固定をやめ、プロジェクトの `tempo_bpm` を props で受けてスナップ・ルーラー目盛りに使う。
- スナップ単位をズームに応じて自動調整 (bar / beat / 1/4 beat)。スナップ選択UI (Off / Bar / Beat / Auto) を既存の「Snap musical」チェックボックスの置き換えとして追加。
- ルーラーに小節番号・拍目盛りを描画 (現状の描画内容を確認し、不足なら追加)。

### 2-6. 複数選択と一括操作
- Shift+クリックで追加選択、空白からのドラッグでラバーバンド選択。
- 選択クリップ群の一括移動・一括削除・一括コピー/複製。`apply_batch` に複数コマンドを積んで1履歴エントリにする。
- 内部の selectedClipId (単一) を selection set に一般化する。ClipInspector等の単一選択前提の箇所は「最後に選択したクリップ」を対象にする。

## 制約

- `apply_batch` / undo / redo / draft / confirm_destructive の既存フローを壊さない。ドラッグ中はプレビューのみ、確定はpointer-up時に1 batch。
- WebGL2描画・query_peaksの仕組みは維持 (修正はよいが置き換えない)。
- Rust側変更が必要になった場合は既存のコマンド/diff体系に整合させる (今回は原則不要のはず)。
- cargo fmt/check/clippy、tsc、vitest、`npm run build` を全て通すこと。既存テストの更新と、スナップ計算・クリップボード配置計算等の純粋ロジックには単体テストを追加すること。

## 完了時の作業

- 検証結果を含む作業レポートを **docs/reports/0044_arrangement_editing_report.md** に保存すること (実装内容、根本原因の説明 (Part 1 の各不具合)、設計判断、既知の制限、テスト結果)。
