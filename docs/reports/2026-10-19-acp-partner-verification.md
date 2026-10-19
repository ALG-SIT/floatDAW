# ACP Partnerの接続・編集検証

## 接続と制作操作

macOS、Rust 1.97.0、Node.js 22のローカル環境で、ヘッドレスDAWと実際のACPアダプターを接続した。実曲や利用者の設定を変更せず、試験用プロジェクトを使った。外部エージェントの認証には既存の認証状態を使った。

| 試験 | 結果 |
| --- | --- |
| Codexの初期化 | ACP v1、HTTP MCP対応、API KeyとChatGPTの認証方法を取得 |
| Claude Agentの初期化 | ACP v1、HTTP MCP対応、Claude SubscriptionとAnthropic Consoleの端末認証方法を取得 |
| Codexの状態取得 | MCPの`get_project_overview`を実行し、トラック数0、revision 0を取得 |
| Claude Agentの状態取得 | MCPの`get_project_overview`を実行し、トラック数0、revision 0を取得 |
| Codexの編集 | `execute_commands`で空のAudioトラック「ACP Acceptance」を1つ追加。トラック数1、クリップ数0、revision 0→1 |
| React画面からの会話 | PartnerでCodexを選択し、接続、依頼、ツール進捗、返答を表示。トラック数1、revision 1を取得 |

両エージェントの会話は`end_turn`で終了した。この終了理由は、モデルの会話終了を示す。音声品質の判定には使わない。音声測定は対象外である（空のAudioトラックを使う接続・編集試験）。

## 再現手順

```bash
FLOAT_CONFIG_DIR="$PWD/tmp/acp-accept/config" target/debug/floatctl launch \
  --project "$PWD/tmp/acp-accept/project" --new-project --no-audio --http-port 0

target/debug/floatctl --project "$PWD/tmp/acp-accept/project" acp_request \
  '{"request":{"action":"connect","agent":"codex","cloud_consent":true}}'

# 接続応答のconnectionを使う。
target/debug/floatctl --project "$PWD/tmp/acp-accept/project" acp_request \
  '{"request":{"action":"prompt","connection":"CONNECTION_ID","text":"get_project_overviewでトラック数とrevisionを取得して。編集はしないで。"}}'

target/debug/floatctl --project "$PWD/tmp/acp-accept/project" state

npm --prefix apps/desktop run floatui -- --project "$PWD/tmp/acp-accept/project" open
npm --prefix apps/desktop run floatui -- --project "$PWD/tmp/acp-accept/project" snapshot
npm --prefix apps/desktop run floatui -- --project "$PWD/tmp/acp-accept/project" screenshot \
  "$PWD/tmp/acp-accept/partner-codex-connected.png"
```

編集試験では、現在のrevisionと`add_track`のCommandスキーマを取得してから、`expected_revision`を指定して追加した。Reactの状態投影と`floatctl state`の両方で、同じトラックとrevisionを確認した。

スクリーンショットは`tmp/acp-accept/partner-codex-connected.png`に出力した。生成物はGitの管理対象に含めない。

## 確認範囲

新規アカウントのブラウザーログインとログインコードの入力は、本人の認証操作を要する。Windows/Linux上のPTY認証とネイティブWebView固有の動作は、このmacOS試験に含めない。

外部エージェントは曲全体を対象にする。内蔵Partnerの選択範囲制限と編集後の自動音声判定は引き継がない。接続方式と制約は[ADR-0115](../adr/0115-external-acp-partners.md)、操作手順は[ACP Partnerガイド](../ai/acp_partner_guide.md)を参照する。

## ローカルブリッジの分割受信

macOSでは、非ブロッキングのUnix listenerから受け付けた接続にも同じ設定が引き継がれる。既存のブリッジは接続ごとのスレッドでブロッキング読み取りを使うため、データが分割して届くと途中で`WouldBlock`を返していた。接続をブロッキングへ戻してから、既存の10秒の読み取り期限を設定する。

回帰テストでは、正常なリクエストを5バイトと残りに分け、100 ms間隔で送って成功することを確認した。巨大リクエストの拒否、トークンの検証、接続数と行サイズの上限は維持する。試験の送信側は、巨大リクエストの送信中に相手が切断する場合も応答を読み、行サイズによる拒否であることを検査する。ブリッジの6件のテストは成功した。

## GUI起動環境と停止

新しくビルドした実行ファイルを、PATHを`/usr/bin:/bin:/usr/sbin:/sbin`に制限して起動した。CodexとClaude Agentの両方でnpmを自動検出し、ACPセッションを作成できた。エージェントからの認証状態通知は、それぞれサブスクの認証状態を示した。

接続前後で試験ランタイムの子プロセスを追跡した。Codexで24個、Claude Agentで9個のプロセスを確認し、停止から1秒後の残留は両方とも0個だった。試験プロジェクトはトラック数0、revision 0のままであり、接続と停止による編集はなかった。

## 品質ゲート

| コマンド | 結果 |
| --- | --- |
| `npm ci` | 成功 |
| `npm run build` | 成功 |
| `npm test` | Vitest 869件とsidecarスクリプト19件が成功 |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 警告0件 |
| `cargo test --workspace` | 1,722件成功、失敗0件、既存のignored 20件 |
| `cargo test -p float-desktop --lib acp::` | 最終の停止・ログイン競合処理を含む11件が成功 |
| `cargo build -p float-desktop --bins` | 成功 |

Rust検証には`CARGO_INCREMENTAL=0`を指定し、workspaceテストのPATHには既存の`training_venv/bin`を加えた。GitHub Actionsは未実行である（変更はローカルブランチに保持）。
