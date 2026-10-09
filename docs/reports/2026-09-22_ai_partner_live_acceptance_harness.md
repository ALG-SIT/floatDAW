# AIパートナー実機受け入れハーネス

`scripts/ai_partner_accept.py` は、監査の固定10シナリオを `.floatproj` ディレクトリの一時コピーに対して実行する。通常のheadlessアプリを起動し、実際の `chat_ai` リクエストを送って、Draftと1秒のA/B Previewの要約を記録する。ランタイムを停止した後、ソースプロジェクトのrevisionと `project.json` のハッシュが変わっていないことを確認する。

ハーネスは、生成されたDraftを採用も却下もしない。プライベートな一時設定ディレクトリを作り、ランタイムの探索ファイルはコピーしたプロジェクトの外に置く。停止後は作業ディレクトリを削除する。リカバリロックがセッションの生存を示している間は、ソースプロジェクトをコピーしない。ソースプロジェクトのパスはJSONLに書かない。

## 実行

通常のデバッグビルドを先に作り、監査対象のモデルをLM Studioに読み込んでおく。実際のプロジェクトディレクトリを渡して実行する:

```bash
python3 scripts/ai_partner_accept.py \
  --project "/path/to/Prism.floatproj" \
  --provider lm_studio
```

LM Studioの既定値は `http://127.0.0.1:1234` と `qwen/qwen3.6-35b-a3b` である。Geminiでは、モデルIDと、アプリの認証情報ストアまたは `FLOAT_GEMINI_API_KEY`、`GEMINI_API_KEY`、`GOOGLE_API_KEY` のいずれかに入ったキーが必要である:

```bash
python3 scripts/ai_partner_accept.py \
  --project "/path/to/Prism.floatproj" \
  --provider gemini \
  --model "<available Gemini model ID>"
```

Jevルーティングは既定で有効である。`FLOAT_JEV_API_KEY`、`JEV_API_KEY`、アプリの認証情報ストア、アプリが対応しているデスクトップのデバッグ用 `.env` の順にキーを解決する。`--no-jev` はprovider単独の比較にのみ使う。キー関連のオプションの値は環境変数名であり、秘密の値ではない。秘密情報は子ランタイムに引き継がれ、プロセス引数、JSONL、進捗出力には入らない。Geminiのクラウド利用への同意は、Geminiの実行を実行者が明示的に選んだときに限り、一時設定の中にだけ設定する。

`--output PATH` でJSONLの出力先を指定する。指定しない場合は、無視される `artifacts/` 配下にタイムスタンプ付きの名前で保存する。`--timeout SECONDS` でリクエストのタイムアウトを設定する。P10では1秒後にキャンセル要求を送り、その後1回リトライする。`--skip-cancel-retry` を指定すると、P10は単一リクエストのままになる。

## JSONLの記録

ファイルには、ライブリクエストごとに1行の `inference` レコードと、最後の `run_summary` 行が含まれる。記録する内容は次のとおりである。フィクスチャIDと期待されるroute。RPCが公開するroute、コンテキスト、schema、トークン、タイミング、validation、repairのテレメトリ。クライアント側で測定したlatency。Draftとコマンドの件数。生音声を省いた要約済みのpreview。LLMの応答テキストと認証情報の値は保存しない。

現在の `chat_ai` RPC応答は、route、コンテキストのバイト数、schemaのバイト数、プロンプトのトークン使用量、TTFT、tool-callの時間、repairの件数を返さない。これらのプロパティはJSONの `null` として記録し、`*_source` マーカーを付ける。ハーネスは応答のどの入れ子階層にあってもcamelCaseとsnake_caseのフィールドを再帰的に認識する。そのため、後からテレメトリが追加されても読み取りは壊れない。`project_state_snapshot_bytes` は `query_state` のバイトサイズであり、プロンプトのコンテキストのバイト数としては扱わない。

P10では、各リクエストの完了直後、リトライ開始前に、Draftとプロジェクトのstateスナップショットを取得する。したがって、キャンセルとリトライの記録は、それぞれの試行自身が作ったDraftだけを報告する。

Qwenでループが起きやすいプロンプトは、P04のgain、P05のreverb、P07のcounter melody、P08の全曲である。各リクエストには `reasoning_effort=off`、上限付きの `max_output_tokens`（既定512）、`max_iterations`（既定2）を付ける。記録には、返された場合のproviderのprompt、completion、reasoningのトークン数、ループの反復回数、tool-callの完了、timeout、provider側の所要時間、リクエスト全体のlatencyを含める。`reasoning_effort_applied` と `max_output_tokens_applied` は、ランタイムが一致するテレメトリを返したときだけ `true` になる。不一致なら `false`、現在のRPCがその値を返さないなら `null` になる。これにより、確認できていない制御を適用済みとして報告せず、失敗として目に見える形にする。

Draftの生成は、現在のCLIで使える検証の境界である。Draftが返るとは、バックエンドが提案をデシリアライズして受理したことを意味する。今後のRPCテレメトリがvalidationの結果やrepairの件数を返す場合は、その値を優先する。実際のコマンド数は、応答の `proposed_batch.commands` から取る。1つのコマンドが複数のエンティティに影響しうるため、Draftの構造化diffの変更件数は別に記録する。

最後の行には、ランタイムの停止、探索ファイルの削除、コピーしたプロジェクトのセッションロックが正常に解放されたこと、残留PIDの確認、ソースプロジェクトのハッシュの一致、コピーしたランタイムのプロジェクトrevisionが変わらなかったことを記録する。`integrity_ok` はこれらの確認をまとめたものである。終了コードが0以外であれば、クリーンアップまたは整合性の確認が一つ以上失敗したか、セットアップが完了しなかったことを意味する。モデルの品質は、各プロンプトのJSONLのvalidationフィールドで確認する。

## オフラインの契約テスト

```bash
PYTHONDONTWRITEBYTECODE=1 python3 -B -m unittest scripts.test_ai_partner_accept
python3 -B scripts/ai_partner_accept.py --help
```

これらのテストは、どのproviderにも接続せずに、プロンプトの安定性、将来のフィールドの収集、旧形式のnull処理、previewの音声の除外、Draftのコマンド数と変更数の分離、秘密情報のredaction、ソースのコピーの安全性、停止状態の検出、Qwenの制御テレメトリを検査する。2026-09-22には、10件のテストがすべて成功した。`--help` も正常に表示され、`git diff --check` も成功した。

## 2026-09-22 Qwenループ修正の検証

修正前は、読み込まれた `qwen/qwen3.6-35b-a3b` で失敗が再現した。P04はcompletionトークンを22,073消費し、そのうち22,072がreasoningトークンだった。tool結果が返らないまま240秒でtimeoutした。エンドポイントへの直接のプローブでも、一般的に使われる思考無効化のフィールドを渡しても、`/v1/chat/completions` はreasoningを出力し続けた。

本番のLM Studioアダプタは、`/v1/responses` を使い、`reasoning.effort=none` を指定するようになった。さらに、閉じた集合のfunction callingを必須にし、用途ごとに出力の上限を設け、Qwenの文書化された非思考時のサンプリング設定を用いる。以下の修正後の実行は、実際のheadlessランタイムと通常の `chat_ai` RPCを用いた。JSONLファイルはローカルの無視されるartifactであり、再現のために名前を記す:

| シナリオ | 結果 | provider側のテレメトリ | Draft / previewの根拠 |
| --- | --- | --- | --- |
| P04 relative gain | 決定論的なgain routeで12.15 msで受理 | モデル呼び出しなし。`route_reason=deterministic_relative_gain` | Draft変更1件。完全忠実度のpreview。ソースは不変 |
| P05 reverb | 3.925秒で受理 | 入力2,483、出力149、**reasoning 0**トークン。provider 3.904秒 | Draft変更1件。完全忠実度のpreview。ソースは不変 |
| P08 full song | 合計24.8秒で受理 | 初期段階: 入力895、出力294、**reasoning 0**トークン。provider 3.05秒 | Draft 1件、変更9件。preview -16.61 LUFS、-4.31 dBTP、重心2,513 Hz。ソースは不変 |

成果物は、`artifacts/ai-partner-acceptance-20260922-103014.jsonl`（P04）、`artifacts/ai-partner-acceptance-20260922-103104.jsonl`（P05）、`artifacts/ai-partner-acceptance-20260922-102119.jsonl`（P08）である。各実行は正常に停止し、ランタイムの探索状態を削除し、残留プロセスを残さず、ソースプロジェクトのハッシュとrevisionを保持した。

Jevはコード上では有効のままで、ルーティングのテストでカバーされている。しかし、これらの実行に使ったシェルには `FLOAT_JEV_API_KEY` と `JEV_API_KEY` が設定されていなかった。そのため、この測定は決定論的なローカルルーターを使ったものであり、ライブのJev API検証とみなしてはならない。P07は、利用可能なフィクスチャに必要なリードノートの素材がなかったため、別途実行していない。P08が、無音ではない実際の音楽生成の検証を担う。
