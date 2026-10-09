# 0056 i18n 多言語対応および韓国語（ko）・ドイツ語（de）サポートの実装レポート

本レポートは、DAW アプリケーション（Float DAW）の多言語対応（i18n）と、韓国語（`ko`）・ドイツ語（`de`）のサポートの実装を記録する。

---

## 1. 変更箇所

### フロントエンド（TypeScript / React）

- `i18n.tsx`（`apps/desktop/src/i18n.tsx`）
  - `Language` 型を `"en" | "ja" | "ko" | "de"` に拡張した。
  - `resolveLanguage()` に、`ko`、`de` のプレフィックスの判定を加えた（`ko` / `ko-KR`、`de` / `de-DE` / `de-CH` など）。
- `locales/en.ts`
  - 新たに加えた UI テキストの翻訳キーを、まとめて定義した。
- `locales/ja.ts`
  - `en.ts` と同期して、すべての翻訳キーに対応する日本語訳を定義した。
- `locales/ko.ts`（新規作成）
  - `en.ts` と同じキーの集合に対して、DAW の一般的な慣習に沿った韓国語の訳を定義した。
- `locales/de.ts`（新規作成）
  - `en.ts` と同じキーの集合に対して、DAW の慣習に沿ったドイツ語の訳を定義した。
- `components/SettingsModal.tsx`
  - 言語選択のドロップダウンに、韓国語と Deutsch を加えた。
- `components/Fader.tsx`
  - フェーダーの `aria-label` を多言語化した。
- `components/PeakMeter.tsx`
  - ピークメーターのリセット用ボタンの `title` 属性を多言語化した。
- `components/TrackHeader.tsx`
  - Arm ボタン、Input ソースの選択ボタンの `aria-label` などを多言語化した。
- `Timeline.tsx`
  - スナップとズームのボタンの `aria-label`、コンテキストメニューの各項目、`window.prompt` の表示テキストなど、ハードコードされていた文言をすべて `t()` に置き換えた。
- `App.tsx`
  - `PianoRoll`、`ClipInspector`、`MediaIssuesBanner`、`PluginHealthIndicator` などの共通コンポーネント内のテキストを多言語化した。
  - ライブラリのブラウザ、トップバー（プロファイルの表示を含む）、トランスポートバー、テンポマップのエディタ、意図（インテント）のストリップ、トラック追加のボタン、Mixer / Device / Piano / Clip のドック、AI の提案ペイン（Proposals / Analysis / Refine Form / Lineage / AB Render）、HTTP アクセスの許可リスト、履歴のペイン、ステータスバー、コマンドパレットなど、シェルの構成要素のハードコードされたテキストを `t()` に置き換えた。
- `i18n.test.ts`
  - `ko`、`de` のロケールのキーの一致、プレフィックスの判定、プレースホルダーの補間に関するテストを加えた。
- `App.test.tsx`
  - `PluginHealthIndicator` の警告文言を変更した（日本語が混ざったハードコードから、多言語化された英語のメッセージへ）。それに伴い、アサーションを更新した。

### バックエンド（Rust / Tauri）

- `settings.rs`（`apps/desktop/src-tauri/src/settings.rs`）
  - 設定の既定値を初期化するとき、環境変数 `LANG`（または `LC_ALL`、`LC_MESSAGES`）のロケールが `ko` または `de` で始まる場合、既定の言語をそれぞれ `"ko"`、`"de"` にする。プレフィックスによる判定を加えた。

---

## 2. 実装の要点と設計判断

1. **DAW の慣習に基づく訳語の統一**
   - ドイツ語と韓国語の訳は、DAW の標準的なメニューと機能の名称に合わせた。
     - ドイツ語の例：Track → Spur、Quantize → Quantisieren、Arm → Aufnahmebereitschaft (Arm)、Zoom → Zoom、Mute → Stummschalten、Solo → Solo
     - 韓国語の例：Track、Quantize、Mute、Solo、Gain、Pitch をそれぞれ、韓国語の DAW で一般的な用語に対応させた。
2. **Command のバッチラベルは翻訳しない（0055 の設計判断を引き継ぐ）**
   - `Timeline.tsx` と `App.tsx` の `applyBatch` に渡されるラベル（例：`"Add audio track"`、`"Duplicate clips"`、`"Move clips"`）は、undo の履歴、監査ログ、AI の学習データの共通のタグとして扱う。そのため、UI の表示言語に関係なく英語のまま維持する。
3. **環境変数（LANG）からの既定値**
   - バックエンドでシステムのロケールが `LANG=ko_KR.UTF-8` や `LANG=de_DE.UTF-8` の場合、プレフィックスの一致によって、既定の言語を `ko` または `de` にする。判定は Rust 側で行う。

---

## 3. 検証の結果

作成時点で、次のすべての検証コマンドをローカル環境で実行し、成功した。

### ① フロントエンドのコンパイルとビルド

- `npx tsc -b`：成功
- `npm run build`：成功（ビルドの成果物が `dist/` に出力されることを確認）

### ② フロントエンドのテスト（Vitest）

- `npx vitest run`：成功（13テストファイル、49テストが全件成功）
  - `i18n.test.ts`：`ja`、`ko`、`de`、`en` の翻訳キーの完全一致、`resolveLanguage` の4言語のプレフィックス判定、プレースホルダーの補間が成功する。
  - `App.test.tsx` の `PluginHealthIndicator` に関するアサーションの変更も成功する。

### ③ バックエンドのテスト（Cargo）

- `cargo test`：成功（すべての単体テストと結合テストが成功する）
- `cargo clippy --workspace -- -D warnings`：成功（警告と lint のエラーなし）
- `cargo fmt --check`：成功（フォーマットのエラーなし）

---

## 4. 残課題

残課題はない。多言語化の対象の網羅、韓国語とドイツ語のサポート、設定の既定値の自動判定、設定画面での選択、各種テストの成功は、いずれも実装済みである。
