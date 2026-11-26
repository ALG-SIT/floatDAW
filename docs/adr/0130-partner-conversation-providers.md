# ADR-0130: 会話ごとにAIサービスを選ぶ

## 決定

設定では ChatGPT アカウント、API、外部エージェント（ACP）をこの順に並べる。新しい会話では接続済みのサービスだけから選び、会話中のピルでは同じサービスのモデルと対応する推論設定だけを変更する。接続や送信に別の同意確認は設けない。OAuth、Keychain、ツール権限、破壊的編集の承認は維持する。

公式 OpenAI は Chat Completions、公式 Anthropic は Messages を使う。モデル一覧はいずれも `/v1/models`（Anthropic は `after_id` でページ送り）。互換接続は同形式を利用し、URLにパス指定がある場合はその配下にAPIの相対パスを付ける。応答は既存の `AiProvider` と編集ハーネスを経由する。HTTPのリダイレクトは追わない。Anthropic SSE は `message_stop` を、OpenAI SSE は `finish_reason` を完了として扱う。未完了応答からは編集ツールを渡さない。互換サーバーがモデル一覧やツール呼び出しを実装していることが前提となる。

互換接続の平文HTTPは、ループバック、RFC 1918、IPv6 ULA（`fc00::/7`）、リンクローカルのアドレスに限る。IPv4射影IPv6はIPv4として判定する。`localhost` や `.local` も名前だけでは許可しない。名前解決で得た全アドレスが許可範囲内にあることを確認し、その結果に接続先を固定する。平文HTTPはプロキシを経由しない。その他はHTTPSを必須とする。ベースURLに資格情報、クエリ、フラグメントは置けない。資格情報はキーチェーンに置き、互換接続のキーを形式・UUID・URLに紐付ける。URLや形式を変えたキーは使い回さない。

既存の `provider`・`endpoint`・`model` は最後に選んだ接続として維持し、接続リストとローカルURLの一覧を追加する。旧ファイルは新しいフィールドを既定値で読み込む。既存のローカルURLは別サービスに切り替える際に一覧へ引き継ぐ。

## 参照

- [OpenAI Models](https://developers.openai.com/api/reference/resources/models/methods/list)
- [OpenAI Chat Completions](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create)
- [Anthropic Models](https://platform.claude.com/docs/en/api/models/list)
- [Anthropic Messages](https://platform.claude.com/docs/en/api/messages/create)
- [Anthropic streaming](https://platform.claude.com/docs/en/build-with-claude/streaming)
- [ChatGPTプランのモデル一覧と推論](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference)
