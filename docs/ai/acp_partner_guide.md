# Codex・Claude AgentをPartnerで使う

Partner画面の「エージェント」で、内蔵Partner、Codex、Claude Agentを切り替えられる。CodexとClaude Agentは自分のアカウントで認証する。課金と利用枠は各エージェントの契約・設定に従う。

## 接続

1. Node.jsとnpmをインストールする。FloatはPATHから`npx`を探す。macOSではHomebrewの標準配置とログインシェルの設定も使う。
2. Partner画面でCodexまたはClaude Agentを選ぶ。
3. 外部送信への同意を選び、「接続」を押す。初回は固定バージョンのACPアダプターをnpmから取得する。
4. ログインが必要な場合は、画面の認証方法を選ぶ。サブスクを使う場合、Codexは「ChatGPT」、Claudeは「Claude Subscription」を選ぶ。
5. ブラウザーの案内に従って認証する。端末へコードを入力する場合は、Partnerのログイン入力欄から送る。
6. 接続後は、同じ画面から曲について相談し、編集を依頼する。

APIキーやプロバイダー設定がエージェント側で有効な場合は、その設定が課金先に影響する。Floatの内蔵Partnerに設定したキーは外部エージェントへ転送しない。

## 編集と停止

外部エージェントの対象は曲全体である。編集はFloatのMCPとCommandBusを通り、履歴とUndoに残る。削除や置き換えなど承認が必要な操作は、Draftを作ってFloat側で確認する。

エージェント自身のファイル・シェル操作で許可を求められた場合は、内容を確認して選ぶ。これらの許可はDAWの編集承認とは別に扱う。

「停止して切断」は、新しいDAW操作を拒否し、エージェントとの接続を終了する。反映済みの編集は残る。必要に応じて履歴からUndoする。再び使う場合は「切断」を押して接続し直す。

内蔵Partnerと外部エージェントの会話は分かれている。切り替えても会話は混ざらず、外部接続はアプリを終了するまで保持する。

## 接続できない場合

- `npx`が見つからない: Node.jsとnpmを確認し、PATHを設定してFloatを起動し直す。
- アダプターの取得に失敗する: npm registryへの接続を確認して再接続する。
- ログイン後も失敗する: エージェント側の認証と課金設定を確認して再接続する。
- 接続が終了した: 「切断」を押してから接続し直す。会話履歴は接続し直すと新しくなる。

## 自動操作

`floatctl`からも同じ`acp_request`を呼べる。接続IDは応答の`connection`を使う。イベントの取得は`poll`、認証方法は初期化応答の`authMethods`に従う。

```bash
floatctl --project P acp_request '{"request":{"action":"connect","agent":"codex","cloud_consent":true}}'
floatctl --project P acp_request '{"request":{"action":"poll","connection":"CONNECTION_ID"}}'
floatctl --project P acp_request '{"request":{"action":"prompt","connection":"CONNECTION_ID","text":"曲の状態を調べて"}}'
floatctl --project P acp_request '{"request":{"action":"disconnect","connection":"CONNECTION_ID"}}'
```

認証用の端末出力や接続情報を、共有するログやレポートへ保存しない。
