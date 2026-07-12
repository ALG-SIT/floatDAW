# 0055: 設定画面(言語 i18n+オーディオ設定)実装レポート

実施日: 2026-07-12
担当: Antigravity(バックエンド、クォータ切れで中断)→ Claude(残り全て+検証)

## 経緯

Antigravity がバックエンド実装(settings.rs、AudioHost ストリーム再構築、TempoMap::resample、
get/set_app_settings、ACL 同期)まで進めた時点でクォータ枯渇により中断。Codex もクォータ上限の
ため、maluyuu の承認のもと残りを Claude が直接実装した。

## 実装内容

### バックエンド(Antigravity 実装+Claude 修正)
- `apps/desktop/src-tauri/src/settings.rs`(新規): AppSettings スキーマ(general.language /
  audio.{output_device, sample_rate, buffer_size, default_input_device, metronome_volume})、
  app config dir の settings.json への保存/読込。デフォルト言語は LANG 環境変数から ja/en 判定。
- `runtime.rs`: AudioHost をメッセージ駆動化し `Reconfigure`(デバイス/SR/バッファ変更)を追加。
  ストリーム再構築は専用スレッドで行い、失敗時は直前の設定へロールバック。
  実効値(actual_sample_rate / actual_buffer_size)を BackendStatusView へ公開。
- `TempoMap::resample`(float-core): サンプルレート変更時に全セグメントのサンプルアンカーを再計算。
- Claude 修正分:
  - clippy 1件(clone_on_copy)修正。
  - `set_app_settings` に `apply_audio: bool` を追加(言語だけの保存でストリーム再構築が
    走らないようにする挙動修正)。
  - `output_devices` コマンド新設(cpal enumerate_devices → id/name/is_default_output)。
  - ACL 3点同期(permissions toml / capabilities main.json / capability_lint EXPECTED_COMMANDS)。
  - settings.rs にラウンドトリップ/デフォルト/破損ファイルの3テスト追加。

### フロントエンド(Claude 実装)
- `src/i18n.tsx`(新規): I18nProvider / useI18n / formatMessage / resolveLanguage。
  辞書ベース、{name} 補間、Provider 外では英語フォールバック。
- `src/locales/en.ts` / `ja.ts`(新規): 全キー対の辞書(en が正、ja は Record<MessageKey, string>
  で型レベルでもキー一致を強制)。
- `src/components/SettingsModal.tsx`(新規): General(言語)/ Audio(出力デバイス・SR・バッファ・
  デフォルト録音入力・メトロノーム音量既定値)タブ。要求値と実効値を併記。Apply ボタンで
  apply_audio=true の保存、言語は選択即時反映+apply_audio=false 保存。
- `App.tsx`: ⚙ボタン(トップバー)、起動時に get_app_settings → 言語適用、
  設定モーダル統合、主要文言の t() 化(トップバー、トランスポート、カウントイン、
  録音バナー、ドックタブ、書き出しダイアログ全体)。
- `TrackHeader.tsx`: Delete track / Default input / Gain / Pan を t() 化。
- `main.tsx`: I18nProvider でラップ。
- `types.ts`: AppSettings / OutputDeviceView / BackendStatus.actual_* を同期。

## 設計判断

- **Command バッチラベルは翻訳しない**: "Move clips" 等のラベルは undo 履歴・監査ログ・
  自己訓練データの一部(AI と人間の共通言語)であり、UI 表示言語に依存させない。
  i18n の対象は UI クロームのみとした。
- **言語保存と音声適用の分離**: set_app_settings の apply_audio フラグで、言語変更時に
  オーディオストリームが再構築される事故を防止。
- 設定は Command/undo に乗せない(0052 のメトロノームと同じ整理)。

## 検証結果(全て PASS)

- `cargo build` / `cargo clippy --workspace -- -D warnings` / `cargo fmt --check`
- `cargo test`: 65 スイート全緑(settings 3テスト含む)
- `npx tsc -b` / `npm run build`
- `npx vitest run`: 13ファイル 49テスト(i18n 5、SettingsModal 5 を新規追加)

## 未解決事項・残課題

- i18n カバレッジ: メインの操作面(トップバー/トランスポート/タブ/書き出し/設定/トラックヘッダ)は
  完了。Timeline コンテキストメニュー項目・PianoRoll ボタン・確認ダイアログの一部・
  ブラウザペインの見出しは未翻訳(次バッチ候補)。
- NullBackend でのストリーム再構築の自動テストは未整備(実機での手動確認項目:
  設定画面からデバイス/SR/バッファ変更→再生継続・実効値表示・ロールバック動作)。
- 言語の OS ロケール初期判定はバックエンド(LANG)とフロント(navigator.language)の二重系。
  保存値があれば常に保存値が優先されるため実害はないが、将来一本化が望ましい。
