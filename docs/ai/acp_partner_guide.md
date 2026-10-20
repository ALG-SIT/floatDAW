# Codex・Claude AgentをPartnerで使う

Partner画面の「エージェント」で、内蔵Partner、Codex、Claude Agentを切り替えられる。CodexとClaude Agentは自分のアカウントで認証する。課金と利用枠は各エージェントの契約・設定に従う。

## 接続

1. Node.jsとnpmをインストールする。FloatはPATHから`npx`を探す。macOSではHomebrewの標準配置とログインシェルの設定も使う。
2. Partner画面でCodexまたはClaude Agentを選ぶ。
3. 外部送信への同意を選び、「接続」を押す。初回は固定バージョンのACPアダプターをnpmから取得する。
4. ログインが必要な場合は、画面の認証方法を選ぶ。サブスクを使う場合、Codexは「ChatGPT」、Claudeは「Claude Subscription」を選ぶ。
5. ブラウザーの案内に従って認証する。端末へコードを入力する場合は、Partnerのログイン入力欄から送る。
6. 接続後は、同じ画面から曲について相談し、編集を依頼する。ログイン方法のボタンは閉じ、アカウントの状態を表示する。認証方法の変更と切断は右上のメニューから行う。
7. 送信欄のモデルピッカーで、接続先が公開するモデルを選ぶ。変更はエージェントの応答後に表示へ反映する。モデルの選択肢がないエージェントは既定モデルを使う。

作曲やMixには`create_midi_part`、`write_notes`、`set_track_mix`など、内蔵Partnerと共通の音楽操作を使える。同梱音源とドラムキットのロードにも対応する。

APIキーやプロバイダー設定がエージェント側で有効な場合は、その設定が課金先に影響する。Floatの内蔵Partnerに設定したキーは外部エージェントへ転送しない。

## 編集と停止

Partnerの対象ピッカーは表示しない。内蔵Partnerと外部エージェントは曲全体を参照し、具体的な対象は依頼文で伝える。編集はFloatのMCPとCommandBusを通り、履歴とUndoに残る。削除や置き換えなど承認が必要な操作は、Draftを作ってFloat側で確認する。

作業の進捗は縦につながる一覧へ表示する。トラック名、音源、小節、ゲイン、実行後のトラック数や音符数を、その操作の入力とFloatが返した結果から表示する。各行を開くとrevisionと完了・失敗・実行中の状態を確認できる。会話を読み返している間は新しいイベントで末尾へ移動しない。

エージェント自身のファイル・シェル操作で許可を求められた場合は、内容を確認して選ぶ。これらの許可はDAWの編集承認とは別に扱う。

「停止して切断」は、新しいDAW操作を拒否し、エージェントとの接続を終了する。反映済みの編集は残る。必要に応じて履歴からUndoする。再び使う場合は「切断」を押して接続し直す。接続先が会話の一覧・読み込みに対応していれば、同じプロジェクトの以前の会話を選べる。

内蔵Partnerと外部エージェントの会話は分かれている。切り替えても会話は混ざらず、外部接続はアプリを終了するまで保持する。対応する接続先では、再接続後も会話の一覧から以前の履歴を読み込める。

## 接続できない場合

- `npx`が見つからない: Node.jsとnpmを確認し、PATHを設定してFloatを起動し直す。
- アダプターの取得に失敗する: npm registryへの接続を確認して再接続する。
- ログイン後も失敗する: エージェント側の認証と課金設定を確認して再接続する。
- 接続が終了した: 「切断」を押してから接続し直す。接続先が履歴の読み込みに対応していれば、接続後に以前の会話を選ぶ。

## 自動操作

`floatctl`からも同じ`acp_request`を呼べる。接続IDは応答の`connection`を使う。イベントの取得は`poll`、認証方法は初期化応答の`authMethods`に従う。モデル変更は`set_model`に`config_id`と`value`を渡す。いずれもセッションの`configOptions`にあるモデルの値を使う。権限モードの変更には使えない。

```bash
floatctl --project P acp_request '{"request":{"action":"connect","agent":"codex","cloud_consent":true}}'
floatctl --project P acp_request '{"request":{"action":"poll","connection":"CONNECTION_ID"}}'
floatctl --project P acp_request '{"request":{"action":"prompt","connection":"CONNECTION_ID","text":"曲の状態を調べて"}}'
floatctl --project P acp_request '{"request":{"action":"disconnect","connection":"CONNECTION_ID"}}'
```

認証用の端末出力や接続情報を、共有するログやレポートへ保存しない。

## レンダーの引数

現在の曲全体をレンダーする`render_preview`には、サンプル単位の`range`だけを渡す。`draft_id`、`expected_revision`、`target`は省く。トラックやクリップの測定には`analyze_audio`を使う。下書きをレンダーする場合は`draft_id`と`expected_revision`の両方を渡し、その下書きの対象を`target`で指定する。

## 操作記録

内蔵PartnerとACPの制作操作は、設定フォルダーの`partner-traces`へローカルJSONLとして残る。ACPではモデル設定、依頼、実際のツール引数と結果、所要時間、revisionを確認できる。ログインコード、認証情報、PCMは記録しない。容量で打ち切った記録には`trace_truncated`が残る。

一回の編集は64件、依頼全体のUndoは4,096件を上限にする。エージェントは`get_capabilities`から実際の上限を取得できる。65回目の小さな編集で一律に止まる扱いをやめ、個別の編集と依頼全体の履歴を別々に検査する。

実モデルの検証には`scripts/acp_production_accept.py`を使う。専用のプロジェクトを起動し、`--project`、`--out`、`--model`、工程ごとの`--prompt`を渡す。runnerは接続先が公開したモデルを選び、ツールイベントと工程前後の状態を記録する。許可要求を自動承認しない。

## 接続先の機能

送信欄で`/`を入力すると、接続先が公開したコマンドの候補と説明を表示する。上下キーで選び、TabまたはEnterで入力する。コマンドを選ぶと、対応する引数ヒントを表示する。接続先が公開する推論設定やモードも送信欄から選べる。これらの設定はFloatの編集承認を変更しない。

ループは検索結果のIDで読み込める。保存したプラグイン音色と、楽器・エフェクト・SENDバスを含むトラックプリセットも、共通APIで検索・保存・呼び出しができる。プラグイン画面での操作が必要な場合は対象インスタンスのエディターを開く要求を出す。接続先自身にcomputer useがある場合、その機能で操作する。
