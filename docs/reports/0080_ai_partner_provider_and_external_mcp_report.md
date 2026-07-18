# Task 0080: AI Partner Provider and External MCP 実装完了レポート

## 1. 背景と要件
本タスク（0080）では、Float DAW において AI パートナー（非リアルタイム LLM 連携）と外部 MCP（Model Context Protocol）連携の完全なバーティカル・スライスを実装しました。モック UI に依存しないセキュリティ、キャンセルの実現、厳格な入力値検証、およびバックエンド主導の構造化されたプロジェクトコンテキスト生成など、製品レベルの要件を満たす実装を行いました。

---

## 2. 実装概要とセキュリティ対応

### A. 抽象化された AI プロバイダ境界（`AiProvider` Trait）
- `ai_provider.rs` に `AiProvider` トレイトを定義し、非同期の `list_models` および `chat` 呼び出しを抽象化しました。
- 動的ディスパッチをサポートするため、各メソッドは `BoxFuture` を返すシグネチャに統一しています。
- トレイト実装体として `RealAiProvider` を追加し、Tauri の State 管理（`Arc<dyn AiProvider>`）として登録し、Tauri コマンドから呼び出せるようにしました。
- **JSON抽出フォールバックの完全排除**: OpenAI / Gemini レスポンスのテキストからの正規表現等による JSON 抽出処理をすべて削除し、名前付きツール呼び出し（`propose_commands`）のみを唯一の有効な Batch 提案ソースとしました。

### B. Gemini 認証と HTTPS ポリシー
- **認証ヘッダー方式**: Gemini API キーは URL クエリパラメータ（`?key=`）ではなく、`x-goog-api-key` ヘッダーを用いて安全に送信されます。
- **厳格なエンドポイントポリシー**:
  - `http` および `https` 以外のスキームは拒否。
  - 認証情報（`userinfo`）やフラグメント（`#...`）を含む URL は即座にエラーと判定。
  - リダイレクトは追従しない（`reqwest::redirect::Policy::none()` を適用）。
  - loopback（`127.0.0.1`, `localhost`）以外の平文 HTTP はすべて拒否。Gemini は本番環境では HTTPS のみを強制。
  - テスト時にモックサーバと安全に通信するため、テスト専用の bypass フラグ（`allow_loopback_http_for_https`）を設計段階でシームとして導入しました。

### C. 本物のキャンセルの実装（`AiRequestRegistry`）
- `tokio_util::sync::CancellationToken` を利用したスレッドセーフな `AiRequestRegistry` を実装。
- Tauri コマンド `chat_ai` は、クライアントから渡される一意 of `request_id` を用いて登録され、`tokio::select!` により、リクエスト処理中に `cancel_ai_request` コマンドが発火された場合に即座に処理を中断し、遅延して届いた提案が適用されないようにガードします。

### D. バックエンド主導 of 構造化コンテキスト生成
- フロントエンドに頼らず、バックエンドの `chat_ai` コマンド内で、現在ロードされているプロジェクトのサンプルレート、テンポ（BPM）、トラック一覧、エフェクト、クリップ情報を詳細かつ安全にテキスト化（構造化）し、`system_instruction` に自動マージします。

### E. MCP Stdio CLI と ProposeOnly ポリシー
- CLI から `--mcp-stdio` で起動された場合は、権限レベルを `PermissionLevel::ProposeOnly` に完全に固定します。引数 `--permission` による権限の昇格要求（`ExecuteSafe` など）は警告を出して無視・拒否するセキュリティ機構を導入しました。
- MCP endpoint 情報を取得するコマンド `mcp_endpoint_info` は、実際の `/mcp` HTTP サーバーパスと、実行中のバイナリパス（`current_exe`）、アクティブなプロジェクトフォルダ（`project_dir`）を動的に取得して JSON エスケープして返します。

---

## 3. フロントエンドの連携と改善

- **キャンセルの紐付け**: チャット生成中に Cancel ボタンが押された際、フロントエンドの生成中フラグ（`aiGenerating`）の初期化とともに `cancel_ai_request(requestId)` コマンドを発火。
- **&nbsp;リトライ機能**: チャット送信のたびに `lastPrompt` ステートに最後のプロンプトを保持。エラー発生時の Retry ボタン押下によって、最後に失敗したプロンプトを自動的に再送するように修正しました。
- **エラー情報の区別**: `timeout`、`429`（レート制限）、`5xx`（サーバーエラー）、`schema validation error` などを判別し、巨大な HTML や内部スタックトレースをダンプさせず、わかりやすいユーザー向けメッセージを表示。
- **ハードコードの排除**: プロバイダ変更（Gemini選択）時にモデル名（`gemini-2.5-flash`）を初期設定せず空にし、送信時にモデル名が非空であることをクライアント側で厳密にバリデーションします。
- **MCP Config 画面の表示変更**:
  - Bound Endpoint 表示を実際の `/mcp` URL に更新。
  - HTTP JSON-RPC 例を `initialize` -> `tools/list` -> `tools/call` の正確なライフサイクルシーケンスで curl 表示。
  - Claude Desktop 設定ファイル用 JSON（config.json）について、バックエンドから動的取得した実行バイナリパスとプロジェクトパスを差し込んで表示するように修正。
- **CSSと多言語化の移行**:
  - チャット表示やステータス表示の巨大なインラインスタイルを `styles.css` へクラス定義（`.chat-messages-list`, `.chat-message`, etc.）として移行。
  - インラインの英語文字列を `en.ts`, `ja.ts`, `de.ts`, `ko.ts` locales へ移行し、多言語表示を完了させました。

---

## 4. 検証結果

### A. バックエンド統合・ユニットテスト（Cargo Tests）
追加したすべての検証用テストを含め、`float-desktop` のテストが全件パスしました。
- `cargo test --test ai_provider_tests` (14 passed)
  - `test_endpoint_validation` (loopback / https の厳格性)
  - `test_endpoint_userinfo_fragment_rejection` (URL脆弱性拒否)
  - `test_redaction_and_secrets` (キーの機密性)
  - `test_list_models_gemini_success` / `test_list_models_openai_success` (正常系)
  - `test_chat_openai_with_tool_call` / `test_chat_gemini_with_tool_call` (Function Call パース確認、Gemini 側でクエリではなくヘッダーに API キーが含まれていることの検証)
  - `test_chat_malformed_json_and_missing_tool` (JSONフォールバック排除の確認、プロポーザルなしの安全な状態へのフォールバック)
  - `test_chat_5xx_error` / `test_chat_429_error` / `test_chat_timeout` (異常系)
  - `test_redirect_rejection` (リダイレクト拒否の確認)
  - `test_cancellation_prevents_late_proposal` (登録キーベースのキャンセルと提案阻止の検証)

- **Tauri Capability Lint**: `cargo test -p float-desktop --test capability_lint` 
  - 新設した 8 個の AI コマンドすべてを個別のパーミッションとして `desktop-commands.toml` と `main.json` に設定し、登録・権限一致テストが正常にパスしました。

### B. フロントエンドテスト（Vitest Tests）
- `vitest run` (23 Test Files, 137 passed)
  - `SettingsModal.test.tsx` をはじめとする全 137 件のテストケースが成功しました。
  - `onChangeAi` 等の型シグネチャ不整合も完全に修正し、TypeScript ビルド（`tsc -b`）もパスしています。
