# Task 0080: AI Partner / External MCP 統合レポート

## 結論

Float DAW 内の AI Partner と、外部クライアント向け MCP の最初の縦断実装を追加した。初回実装後の独立レビューで公開阻害点が見つかったため、外部 MCP の権限分離、キャンセル競合、クラウド同意、ツール呼び出し検証、ローカル接続先制限を追加修正した。

本タスクで AI が生成する編集は自動実行されない。DAW 内 AI と外部 MCP のどちらも Draft を作成し、ユーザーが DAW の信頼済み UI で採用した場合だけプロジェクトへ反映される。

## 実装内容

### AI プロバイダー

- `AiProvider` 境界を設け、Ollama / LM Studio の OpenAI 互換 API と Gemini API を実装した。
- 設定画面から接続先、モデル、タイムアウト、認証情報を設定できる。
- 認証情報は OS キーチェーンまたはセッションメモリへ保存し、通常設定ファイルへ平文保存しない。
- Gemini の API キーは URL ではなく `x-goog-api-key` ヘッダーで送る。
- Gemini のツール定義は `parametersJsonSchema` を使用する。
- 応答本文から JSON を推測抽出せず、名前が一致する単一の `propose_commands` ツール呼び出しだけを受理する。複数呼び出し、未知のツール名、不正な引数、Batch スキーマ不一致は拒否する。
- Ollama / LM Studio の接続先は loopback（`localhost`、`127.0.0.0/8`、`::1`）に限定した。userinfo、fragment、非 HTTP(S)、リダイレクトを拒否する。
- HTTP エラー本文や内部スタックを UI へそのまま返さず、状態コードを基に分類したメッセージへ変換する。

### プロジェクトコンテキストと同意

- コンテキストはフロントエンド入力ではなく、バックエンドが現在のプロジェクト状態から生成する。
- トラック ID、クリップ ID、配置、長さ、ミキサー状態、エフェクト、利用可能な Action Registry を含める。
- 音声バイト、ファイルパス、Media ID は含めない。
- Gemini への送信は UI の確認だけでなく、永続化済み設定をバックエンドでも検証する。未同意や設定ファイル欠落時は送信しない。

### キャンセルと多重送信

- リクエストごとの `CancellationToken` を登録し、キャンセル、プロジェクト引き継ぎ、アプリ終了時に中断する。
- キャンセル確認をプロバイダー待機後だけでなく Draft 保存直前にも行う。
- フロントエンドは同期的な request gate で同時送信を一件に制限し、キャンセル済みまたは古い要求の遅延応答を表示・提案へ反映しない。
- 同じ request ID が再登録された場合は古い token をキャンセルする。

### 外部 MCP

- パッケージ済みデスクトップの `--mcp-stdio` と standalone `float-daw` は常に `ProposeOnly` で起動する。
- 外部入口の `--permission` は無視せずエラーとして拒否する。
- 常駐 HTTP MCP 用 `ToolApi` を内部 UI 用 `ToolApi` から分離し、共有するのは Draft Store と Engine State のみにした。外部 HTTP MCP は `ActionSource::Mcp` / `ProposeOnly`、内部 UI は信頼済み採用経路を保持する。
- 外部 HTTP / stdio から `execute_commands` と `adopt_draft` は拒否される。`propose_commands` で作った Draft は DAW UI から採用・Undo できる。
- UI には curl の疑似ライフサイクルではなく、Streamable HTTP クライアント記述子と stdio クライアント設定 JSON を表示する。実行ファイル・プロジェクトパスに空白があっても JSON 配列として保持される。

### UI

- Partner タブに履歴、生成状態、Cancel、Retry、提案一覧を追加した。
- 設定、同意、エラー、MCP 接続情報を英語・日本語・ドイツ語・韓国語へ追加した。
- API エラーは timeout、429、5xx、schema、cancelled などへ分類する。

## 検証

- AI provider 統合テスト: 16件成功
- AI キャンセル直前境界・コンテキスト秘匿テスト: 2件成功
- MCP stdio プロセステスト: 2件成功
- MCP HTTP 権限分離 → Draft 共有 → 信頼済み採用 → Undo の統合テスト: 成功
- フロントエンド: 23ファイル / 139件成功
- TypeScript 型検査・Vite production build: 成功
- `cargo fmt --all -- --check`: 成功
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功
- `cargo test --workspace`: 成功（既存の明示的な benchmark / release-only テスト5件は ignored）

### 実ローカルモデル検証（2026-07-19）

モックではなく、ローカルで起動中の各サーバーへ `RealAiProvider` から接続し、モデル一覧取得、完全な Float `Batch` JSON Schema を指定した生成、`propose_commands` の解析、`float_core::Batch` へのデシリアライズ、`AddTrack` 1件の内容検証まで実施した。

- Ollama `http://127.0.0.1:11434` / `qwen3.6:27b`: 成功（101.79秒）
- LM Studio `http://127.0.0.1:1234` / `qwen/qwen3.6-27b`: 成功（118.09秒）

LM Studioの初回試験では、名前付きOpenAI `tool_choice`オブジェクトがHTTP 400で拒否された。LM Studioが公開する互換仕様に合わせて同プロバイダーだけ文字列 `"required"` を送るよう修正し、自動契約テストを追加した後、実モデル生成まで成功した。Ollamaは従来どおり名前付き関数選択を使う。

再実行用に以下の ignored live tests を追加した。接続先とモデルは `FLOAT_LIVE_OLLAMA_ENDPOINT` / `FLOAT_LIVE_OLLAMA_MODEL` / `FLOAT_LIVE_LM_STUDIO_ENDPOINT` / `FLOAT_LIVE_LM_STUDIO_MODEL` で差し替えられる。

- `live_ollama_generates_valid_float_batch`
- `live_lm_studio_generates_valid_float_batch`

## 残る確認・制約

- 実 Gemini アカウントへの接続はこの環境では未確認。OllamaとLM Studioは実ローカルモデルで確認済み。
- 実 Claude Desktop 等からの接続と、Tauri 画面上の手動操作は未確認。
- 応答ストリーミングは未実装。現在は一括応答で、Cancel はネットワーク待機と Draft 公開を中断する。
- Task 0079 の音声取り込みはデコード・必要なリサンプル後にクリップを公開する。波形キャッシュは高速化済みだが、長尺素材の段階的なクリップ公開は今後の追加改善候補。
