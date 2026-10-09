# 0055: 設定画面（言語 i18n + オーディオ設定）実装レポート

2026-07-12 時点の結果である。

## 実装内容

### バックエンド

- `apps/desktop/src-tauri/src/settings.rs`（新規）
  - `AppSettings` のスキーマ。`general.language` と、`audio.{output_device, sample_rate, buffer_size, default_input_device, metronome_volume}` を持つ。
  - アプリの設定ディレクトリの `settings.json` へ保存と読み込みを行う。
  - 既定の言語は、環境変数 `LANG` から ja / en を判定する。
- `runtime.rs`
  - AudioHost をメッセージ駆動にし、`Reconfigure`（デバイス、サンプルレート、バッファの変更）を加えた。
  - ストリームの再構築は専用のスレッドで行う。失敗したら直前の設定へロールバックする。
  - 実効値（`actual_sample_rate` / `actual_buffer_size`）を `BackendStatusView` へ公開する。
- `TempoMap::resample`（float-core）
  - サンプルレートを変えたとき、全セグメントのサンプルのアンカーを再計算する。
- その他の変更
  - 既存の clippy 警告（clone_on_copy）1件を修正した。
  - `set_app_settings` に `apply_audio: bool` を加えた。言語だけを保存する場合は、ストリームを再構築しない。
  - `output_devices` コマンドを新設した（cpal の enumerate_devices から、id / name / is_default_output を返す）。
  - ACL の3点（permissions の toml、capabilities の main.json、capability_lint の EXPECTED_COMMANDS）を同期した。
  - settings.rs に、ラウンドトリップ、既定値、壊れたファイルの3つのテストを加えた。

### フロントエンド

- `src/i18n.tsx`（新規）：I18nProvider、useI18n、formatMessage、resolveLanguage を実装した。辞書ベースで、`{name}` の補間を行う。Provider の外では英語にフォールバックする。
- `src/locales/en.ts` と `ja.ts`（新規）：全キーの対になる辞書。英語の辞書を正とし、ja は `Record<MessageKey, string>` によって、型の段階でもキーの一致を強制する。
- `src/components/SettingsModal.tsx`（新規）：General タブ（言語）と Audio タブ（出力デバイス、サンプルレート、バッファ、既定の録音入力、メトロノームの音量の既定値）を持つ。要求値と実効値を併記する。Apply ボタンで `apply_audio=true` として保存する。言語は選んだ時点で反映し、`apply_audio=false` で保存する。
- `App.tsx`：トップバーの⚙ボタン。起動時に `get_app_settings` を呼び、言語を適用する。設定モーダルを統合する。主要な文言を `t()` に置き換えた（トップバー、トランスポート、カウントイン、録音のバナー、ドックのタブ、書き出しダイアログ全体）。
- `TrackHeader.tsx`：Delete track、Default input、Gain、Pan を `t()` に置き換えた。
- `main.tsx`：I18nProvider で包んだ。
- `types.ts`：AppSettings、OutputDeviceView、BackendStatus の `actual_*` を同期した。

## 設計判断

- **Command のバッチラベルは翻訳しない**：「Move clips」などのラベルは、undo の履歴、監査ログ、AI の学習データに使われる。そのため、UI の表示言語に依存させない。i18n の対象は UI の枠組みだけとする。
- **言語の保存と音声の適用を分離する**：`set_app_settings` の `apply_audio` フラグにより、言語を変えてもオーディオのストリームが再構築されない。
- 設定は Command や undo には乗せない。メトロノームの設定と同じ扱いである。

## 検証の結果

すべて成功した。

- `cargo build`、`cargo clippy --workspace -- -D warnings`、`cargo fmt --check`
- `cargo test`：65スイートがすべて成功した（settings の3テストを含む）
- `npx tsc -b`、`npm run build`
- `npx vitest run`：13ファイル、49テスト（i18n の5、SettingsModal の5を新規に追加）

## 未解決事項・残課題

- **i18n のカバレッジ**：メインの操作面（トップバー、トランスポート、タブ、書き出し、設定、トラックヘッダー）は翻訳済みである。未翻訳の範囲は次のとおり。Timeline のコンテキストメニューの項目、PianoRoll のボタン、確認ダイアログの一部、ブラウザペインの見出し。
- **ストリーム再構築の自動テスト**：NullBackend でのストリーム再構築の自動テストはない。実機で次を確認する。設定画面からデバイス、サンプルレート、バッファを変更した後も再生が続くこと、実効値が表示されること、ロールバックが動くこと。
- **言語の初期判定**：OS ロケールの判定は、バックエンド（LANG）とフロントエンド（navigator.language）の二系統になっている。保存された値があれば、保存された値が優先されるため、実害はない。将来は一本化することが望ましい。
