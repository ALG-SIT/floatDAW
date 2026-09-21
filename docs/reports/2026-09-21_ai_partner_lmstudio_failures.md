# AIパートナーがLM Studioで失敗する原因と修正

実機のLM Studio（`http://127.0.0.1:1234`、`qwen/qwen3.8-27b`）に対して実際に推論を行い、
`floatctl` のヘッドレス経路（`chat_ai`）で再現・修正・再検証した。

## 根本原因

`propose_commands` のツールスキーマは `schemars::schema_for!(float_core::Batch)` の全文で、
compact JSONで約54 KB、**プロンプトトークンだけで約15,280**を占める。

| 送信内容 | prompt_tokens |
| --- | --- |
| メッセージのみ（スキーマなし） | 69 |
| メッセージ + `propose_commands` スキーマ | 15,349 |

ローカルモデルは1トークンも出力しないうちにこの15k分のprefillを終える必要があり、
生成完了までが長くなる。この前提の上で、4つの欠陥が重なって失敗していた。

## 欠陥と修正

### 1. 既定タイムアウト30秒が短すぎた（再現済み）

「Add a reverb send to make the mix feel more spacious.」は既定の30秒で必ず失敗し、
同じ要求をタイムアウトを延ばして実行すると77秒で成功した。

`DEFAULT_AI_TIMEOUT_SECONDS` を `ai_provider.rs` に定義し30→180秒へ変更。
`settings.rs` の既定値と `commands.rs` の2箇所のフォールバックを同定数に統一し、
設定UIの上限を300→900秒へ広げた。

### 2. トランスポート失敗のメッセージが無意味だった（再現済み）

`reqwest` の `Display` は timeout でも connection refused でも
`error sending request for url (...)` としか出さない。
`App.tsx` は `errStr.includes("timeout")` でタイムアウトを判定しているため、
翻訳済みの `ai.errorTimeout`（「タイムアウトを増やしてください」）に**到達できなかった**。

`describe_transport_error` を追加し、`is_timeout` / `is_connect` / `is_decode` を分類する。

| 状況 | 修正前 | 修正後 |
| --- | --- | --- |
| タイムアウト | `error sending request for url (...)` | `Request timed out before the provider finished responding. Local models often need a longer AI timeout; increase it in Settings.` |
| サーバ未起動 | `error sending request for url (...)` | `Could not connect to the AI provider endpoint. Check that the local server is running and that the endpoint is correct.` |

### 3. HTTPエラー本文を捨てていた（再現済み）

LM Studioは構造化されたエラー本文を返すが、`HTTP error: status {}` だけを残して破棄していた。
`list_ai_models` は埋め込みモデル（`text-embedding-nomic-embed-text-v1.5`）も列挙するため、
それを選ぶと `HTTP error: status 400 Bad Request` のみが表示され原因が分からない。

`describe_http_error` を追加。**`error.message` フィールドのみ**を300文字まで転送し、
生の本文は転送しない（AGENTS.md の「外部サービスの本文をそのまま出さない」に従う）。
非JSON本文の場合はステータスのみを返す（内部パス漏洩の回帰テストあり）。

修正後: `HTTP error: status 400 Bad Request - Invalid model identifier "text-embedding-nomic-embed-text-v1.5". Please specify a valid downloaded model (...)`

### 4. plugin_idを推測するしかなく、エフェクト要求が必ず失敗していた（再現済み）

1〜3を直した後に露出した本命。`InsertEffect.plugin_id` のスキーマ説明は
「Provider-defined plugin identifier」の自由文字列のみで、
`builtin:` / `clap:` / `vst3:` / `au:` の接頭辞規則も利用可能なプラグインも一切伝えていない。
モデルは接頭辞なしのIDを生成し、`CommandError::InvalidPluginId` で必ず検証失敗した。
「reverbを足す」「EQを足す」というDAWで最も自然な要求が全滅していた。

加えて `ToolError` の `Display` は `message` しか書かないため、
`details["reason"]` に入っている実際の理由が捨てられ、UIには
`The command batch failed validation.` としか出ていなかった。

- `commands.rs` に `proposal_error_string` を追加し、提案境界で `reason` / `hint` / その他detailを展開する。
- `build_ai_context` に「=== Available Plug-ins ===」節を追加し、
  `BuiltInBackend::scan()` の実データから有効な `plugin_id` を列挙する。接頭辞規則も明記する。
- 接頭辞を各層で書き直さないよう、`float_plugin` に `BackendKind::wire_prefix()` と
  `PluginId::qualified()` を追加した（`float-core` の `parse_plugin_id` の逆変換）。

## 検証

LM Studio実機に対する `floatctl` ヘッドレス実行。

| 要求 | 修正前 | 修正後 |
| --- | --- | --- |
| Add a reverb send... | 30秒でタイムアウト → 延長すると `The command batch failed validation.` | 成功。`builtin:float.reverb` を使用しdraft生成 |
| 埋め込みモデルを指定 | `HTTP error: status 400 Bad Request` | モデルIDが無効である旨をLM Studioの文言で表示 |
| エンドポイント未起動 | `error sending request for url (...)` | 接続できない旨と確認手順を表示 |

修正後のreverb要求では、モデル自身が応答文中で
「Float Reverb is the only reverb in the available plug-in list」と述べており、
追加したコンテキストが実際に参照されている。

回帰テスト: `ai_provider_tests.rs` に5件（タイムアウト文言、接続失敗文言、
プロバイダ詳細の転送、非構造化本文を転送しないこと、既定タイムアウトと設定既定値の一致）、
`float-plugin` に2件（`qualified()` が `float-core` の受け付ける形式であること）。

## 未対応（設計判断が必要）

約15,280トークンのスキーマ自体は縮小していない。これは Tool API のスキーマ契約に関わるため、
別途ADRで扱うべき。現状の影響:

- LM Studio側のコンテキスト長が既定の4096のままだと、この時点で破綻する。
- 1リクエストあたり77秒程度かかり、体感は良くない。
- `list_ai_models` が埋め込みモデルも列挙する点は未修正（欠陥3により自己診断可能にはなった）。
