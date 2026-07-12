# 0056: i18n 完全化 + 韓国語/ドイツ語対応

## 背景
0055 で i18n 基盤(en/ja、辞書ベース、`src/i18n.tsx` + `src/locales/{en,ja}.ts`)を導入したが、
カバレッジが主要操作面のみに留まっている。また対応言語を ko(韓国語)/ de(ドイツ語)へ拡張したい。

## 要件

### 1. 未翻訳文字列の全面 t() 化
対象(必ず全ファイルを走査して網羅すること):
- `Timeline.tsx`: コンテキストメニュー全項目(Duplicate / Split / Delete / Mute / Unmute /
  Reverse / Forward / Set clip color / Crossfade / マーカー操作 / Zoom in/out / Add marker 等)、
  prompt() の文言("Enter new marker name:" 等)、aria-label。
- `App.tsx`: PianoRoll のボタン・ラベル(Quantize / Transpose / Humanize / Legato / Normalize 等)、
  確認ダイアログ、ブラウザペイン見出し、Device Chain タブ内の文言
  ("No effects on ..."、"Enabled"/"Bypassed"、"Retry" 等)、
  日本語ハードコード("トラックを選択してください" 等)、その他英語ハードコード全て。
- `components/` 配下の残り(Fader / Knob / PeakMeter の aria-label 等)。

### 2. 翻訳しないもの(設計判断の維持)
- Command バッチラベル(`label: "Move clips"` 等)は undo 履歴・監査ログ・自己訓練データの
  共通言語なので翻訳しない(0055 の設計判断)。
- ログ・エラーの内部メッセージも対象外。UI に表示するエラー文言はキー化してよい
  ({message} 補間で原文を埋め込む形を推奨)。

### 3. ko / de ロケール追加
- `src/locales/ko.ts` / `de.ts` 新規。`Record<MessageKey, string>` で en とのキー一致を型強制。
- 訳語は DAW の慣習に沿った自然なものにする(例: de では Track=Spur, Export=Exportieren,
  ko では Track=트랙, Settings=설정 など。機械的直訳を避ける)。
- `i18n.tsx`: resolveLanguage を ko/de 対応(navigator.language の "ko", "de" プレフィックス判定)。
- `SettingsModal.tsx`: 言語選択肢に 한국어 / Deutsch を追加(settings.languageKo / languageDe キー)。
- バックエンド `src-tauri/src/settings.rs`: language 許容値に "ko"/"de" を追加し、
  LANG 環境変数からの初期判定も対応。既存 settings.json との後方互換を維持。
- `types.ts` の AppSettings 型を同期。

### 4. テスト
- 全ロケールのキー整合テスト(en のキー集合と ko/de/ja が一致)。
- resolveLanguage の ko/de 判定テスト。
- 既存テスト全緑を維持。ハードコード検出の簡易テスト(主要コンポーネントのレンダー結果に
  生の日本語が残っていない等)は任意だが推奨。

## 検証(全て PASS させること)
- `cd apps/desktop && npx tsc -b && npm run build && npx vitest run`
- `cargo test -p float-tauri 2>/dev/null || cargo test`(settings 関連)
- `cargo clippy --workspace -- -D warnings && cargo fmt --check`

## 成果物
- 実装一式のコミットはしない(レビューは呼び出し側が行う)。
- 作業結果まとめを `docs/reports/0056_i18n_multilanguage_report.md` に保存すること。
  内容: 変更ファイル一覧、追加キー数、設計判断、検証結果、残課題。
