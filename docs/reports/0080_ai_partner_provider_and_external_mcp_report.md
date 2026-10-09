# タスク 0080: AI Partner と外部 MCP の統合報告

## 結論

Float DAW 内の AI Partner と、外部クライアント向け MCP の最初の縦断実装を追加した。独立レビューで公開を妨げる問題が見つかったため、外部 MCP の権限分離、キャンセルの競合、クラウド送信の同意、ツール呼び出しの検証、ローカル接続先の制限を追加で修正した。

AI が生成する編集は自動実行されない。DAW 内の AI と外部 MCP のどちらも Draft を作成し、ユーザーが DAW の信頼済み UI で採用したときだけプロジェクトへ反映される。

## 実装内容

### AI プロバイダー

- `AiProvider` 境界を設け、Ollama と LM Studio の OpenAI 互換 API、および Gemini API を実装した。
- 設定画面で接続先、モデル、タイムアウト、認証情報を設定できる。
- 認証情報は OS のキーチェーンまたはセッションメモリに保存し、通常の設定ファイルへ平文で保存しない。
- Gemini の API キーは URL ではなく `x-goog-api-key` ヘッダーで送る。
- Gemini のツール定義には `parametersJsonSchema` を使う。
- 応答本文から JSON を推測して抽出しない。名前が一致する単一の `propose_commands` ツール呼び出しだけを受理する。複数の呼び出し、未知のツール名、不正な引数、Batch スキーマの不一致は拒否する。
- Ollama と LM Studio の接続先は loopback（`localhost`、`127.0.0.0/8`、`::1`）に限定する。userinfo、fragment、HTTP(S) 以外のスキーム、リダイレクトは拒否する。
- HTTP のエラー本文や内部のスタックは UI へそのまま返さない。ステータスコードに基づく分類済みのメッセージに変換する。

### プロジェクトコンテキストと同意

- コンテキストはフロントエンドの入力ではなく、バックエンドが現在のプロジェクト状態から生成する。
- トラック ID、クリップ ID、配置、長さ、ミキサーの状態、エフェクト、利用可能な Action Registry を含める。
- 音声のバイト列、ファイルパス、Media ID は含めない。
- Gemini への送信は、UI の確認に加えて、永続化された設定をバックエンドでも検証する。未同意のとき、または設定ファイルが欠けているときは送信しない。

### キャンセルと多重送信

- リクエストごとに `CancellationToken` を登録し、キャンセル、プロジェクトの引き継ぎ、アプリ終了のときに中断する。
- キャンセルの確認は、プロバイダーの待機後だけでなく、Draft の保存直前にも行う。
- フロントエンドは同期的な request gate で同時送信を 1 件に制限する。キャンセル済みの要求、または古い要求の遅延応答は、表示にも提案にも反映しない。
- 同じ request ID が再登録された場合は、古い token をキャンセルする。

### 外部 MCP

- パッケージ済みデスクトップの `--mcp-stdio` と standalone の `float-daw` は、常に `ProposeOnly` で起動する。
- 外部の入口で `--permission` が指定された場合は、無視せずエラーとして拒否する。
- 常駐 HTTP MCP 用の `ToolApi` を、内部 UI 用の `ToolApi` から分離した。共有するのは Draft Store と Engine State だけである。外部 HTTP MCP は `ActionSource::Mcp` と `ProposeOnly` で動き、内部 UI は信頼済みの採用経路を保持する。
- 外部の HTTP と stdio からは `execute_commands` と `adopt_draft` を拒否する。`propose_commands` で作った Draft は、DAW の UI から採用でき、Undo もできる。
- UI には Streamable HTTP のクライアント記述子と、stdio のクライアント設定 JSON を表示する。実行ファイルやプロジェクトのパスに空白があっても、JSON 配列として正しく保持される。

### UI

- Partner タブに履歴、生成状態、Cancel、Retry、提案一覧を追加した。
- 設定、同意、エラー、MCP 接続情報の文言を英語、日本語、ドイツ語、韓国語に追加した。
- API エラーは timeout、429、5xx、schema、cancelled などに分類する。

## 検証

- AI プロバイダーの統合テスト: 16 件成功
- AI のキャンセル直前の境界と、コンテキストの秘匿のテスト: 2 件成功
- MCP stdio のプロセステスト: 2 件成功
- MCP HTTP の権限分離 → Draft の共有 → 信頼済みの採用 → Undo の統合テスト: 成功
- フロントエンド: 23 ファイル / 139 件成功
- TypeScript の型検査と Vite のプロダクションビルド: 成功
- `cargo fmt --all -- --check`: 成功
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功
- `cargo test --workspace`: 成功（既存の明示的な benchmark と release 専用のテスト 5 件は ignored）

### 実ローカルモデルの検証（2026-07-19）

モックではなく、ローカルで起動中の各サーバーに `RealAiProvider` から接続して検証した。確認した内容は次のとおり。

- モデル一覧の取得
- 完全な Float `Batch` の JSON Schema を指定した生成
- `propose_commands` の解析
- `float_core::Batch` へのデシリアライズ
- `AddTrack` 1 件の内容の検証

結果は次のとおり。

- Ollama `http://127.0.0.1:11434` / `qwen3.6:27b`: 成功（101.79 秒）
- LM Studio `http://127.0.0.1:1234` / `qwen/qwen3.6-27b`: 成功（118.09 秒）

LM Studio では、名前付きの OpenAI `tool_choice` オブジェクトが HTTP 400 で拒否された。LM Studio が公開する互換仕様に合わせ、このプロバイダーだけ文字列 `"required"` を送るように修正した。自動の契約テストを追加し、実モデルでの生成が成功した。Ollama は名前付きの関数選択を使う。

再実行用に、次の ignored の live テストを追加した。接続先とモデルは、環境変数 `FLOAT_LIVE_OLLAMA_ENDPOINT` / `FLOAT_LIVE_OLLAMA_MODEL` / `FLOAT_LIVE_LM_STUDIO_ENDPOINT` / `FLOAT_LIVE_LM_STUDIO_MODEL` で差し替えられる。

- `live_ollama_generates_valid_float_batch`
- `live_lm_studio_generates_valid_float_batch`

## 未確認の範囲と制約

- 実際の Gemini アカウントへの接続は、この環境では未確認である。Ollama と LM Studio は実ローカルモデルで確認済みである。
- 実際の Claude Desktop などからの接続と、Tauri 画面上の手動操作は未確認である。
- 応答のストリーミングは未実装である。現在は一括で応答を受け取り、Cancel はネットワークの待機と Draft の公開を中断する。
- タスク 0079 の音声取り込みは、デコードと必要なリサンプルの後にクリップを公開する。波形キャッシュは高速化済みだが、長尺素材でクリップを段階的に公開することは今後の改善候補である。
