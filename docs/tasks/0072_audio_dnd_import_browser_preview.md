# 0072 オーディオ D&D インポート + ブラウザ試聴 (UI / tauri)

担当: Antigravity (agy --print, Gemini 3.5 Flash) / 設計責任: Fable
前提: 0067 マージ済 (HEAD)。計画: docs/float_daw_phase6_5_plan.md

## 目的
(1) OS のファイルをタイムラインへドラッグ&ドロップしてオーディオを取り込めるようにする。
(2) 取り込み前/ライブラリのファイルをブラウザパネルで試聴 (プレビュー再生) できるようにする。
全DAW標準のワークフロー。現状はボタン→ファイルダイアログの import のみ。

## 背景 (Fable 確認済みの現状)
- バックエンドの取り込みは既存: tauri コマンド `import_media`
  (apps/desktop/src-tauri/src/commands.rs:123) が内部で `import_media_path(&path)` を呼ぶ。
- UI 側は App.tsx:1398/1446 で `invoke("import_media")` をボタンから呼ぶのみ
  (ファイルダイアログ経由)。D&D と試聴は未実装。

## 実装対象
1. **ドラッグ&ドロップ取り込み**: タイムライン領域への OS ファイルドロップを受け、
   ドロップ先トラック/位置にオーディオを配置。tauri のファイルドロップイベント
   (webview の file-drop) を用い、パスを `import_media_path` 相当へ渡す。
   - 既存 `import_media` がダイアログ前提なら、パス引数を受ける tauri コマンド
     (`import_media_paths(paths)` 等) を追加してよい (facade/commands に薄く追加)。
2. **ブラウザ/試聴パネル**: 取り込み対象や最近のファイルを一覧し、選択で短いプレビュー
   再生 (停止/再生) ができる簡易パネル。既存の再生/デコード経路を再利用。重い実装は不要、
   まず wav の試聴が動くこと。
3. i18n: 追加 UI 文言を en/ja/ko/de 全ロケールに追加 (既存 locales 規約に従う)。

## 対象外 / 変更禁止
- crates/ の DSP/エンジンのオーディオ合成ロジック変更 (0069 と並行のため衝突回避)。
  必要な tauri/facade の薄い追加は可だが、graph.rs 等の RT 経路は触らない。
- 0067/0068/0070/0071 の領域。App.tsx の大規模分割はしない。

## 守るべき内部契約
- 取り込みは既存の Command / facade 経路を通す (直接状態を書き換えない)。
- 既存の import ボタン動線を壊さない。

## 受け入れ条件
1. タイムラインへ wav をドロップ→クリップとして取り込まれ配置される。
2. ブラウザパネルでファイルを選択し試聴 (再生/停止) できる。
3. `npx tsc -b && npm run build && npx vitest run` 全緑。追加ロジックに最小のテスト。
4. cargo が絡む変更をした場合は `cargo build && cargo test` も緑。

## 実行すべき検証 / 運用ルール
- tsc -b / npm run build / vitest run を自分で実行しログ報告 (PASS 自己申告のみ不可、
  実行結果を貼ること)。
- 既存の未コミット変更を壊さない。無関係変更なし。commit/push/reset/clean しない。
- 終了時 `docs/reports/0072_audio_dnd_import_browser_preview_report.md` を規約形式で作成。
- **重要**: 実装した内容と報告が乖離しないこと。未実装項目は正直に「未実装」と記載。
