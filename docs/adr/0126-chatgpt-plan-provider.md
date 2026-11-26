# ADR-0126: 内蔵PartnerでChatGPTプランを使う

- 状態: 採用

## 背景

Float DAWをOSSとして公開し、ローカルで実行することを前提に、OpenAIのSign in with ChatGPTで利用者のChatGPTプランを使う。内蔵Partnerの`AiProvider`を追加し、[ADR-0080](0080-ai-provider-boundary-and-credentials.md)のルーター、提案Batch、Draft、採用とUndoを維持する。外部ACPの認証・課金は[ADR-0115](0115-external-acp-partners.md)に従う。

## 認証と保存

システムブラウザを使う公開OAuthクライアントとする。初回に発行されたクライアントIDを検証済みのアカウントに関連付け、同じホストIDとともに再利用する。コールバックの宛先は`127.0.0.1`の`/auth/callback`に固定し、試行ごとにstate、nonce、PKCE S256を生成する。OpenAIの発行者メタデータが示すJWKSを使い、IDトークンの署名、発行者、対象クライアント、有効期限、nonceを検証する。推論の許可はIDトークンではなく、トークン交換が返す`chatgpt.tokens.use.direct`で判定する。

資格情報はOSの`KeychainSecretStore`にまとめて保存する。設定に残すのはホストID、登録の対応、利用案内の表示状態である。トークンはIPC、会話ログ、WebViewのストレージへ渡さない。更新を直列化し、回転したリフレッシュトークンと他のトークン情報を一緒に置き換える。一時障害では資格情報を保持し、期限切れや失効が確認できた場合は再サインインを案内する。サインアウトは失効を試みてからローカルの資格情報を消去し、失効を確認できなかった場合はその旨を知らせる。

macOSではChatGPTセッションを他のAI資格情報と同じキーチェーン項目にまとめる。リフレッシュ前と失効したセッションの削除前には、旧版が書く個別項目も確認する。別のセッションが見つかった場合はそれを移行し、失効した応答を根拠に削除しない。自動の状態照会はキーチェーンで拒否された読み取りを繰り返さず、旧項目の探索も止める。利用者が明示的に接続を試すときは、対象の資格情報を再試行できる。Windows/Linuxは従来どおり個別項目を直接読み書きする。

GUIとヘッドレスは、同じOS資格情報に対する更新とサインアウトを、既定の設定フォルダに置くファイルロックで直列化する。Windowsの資格情報ストアではパスワードがUTF-16で2,560バイトまでのため、すべてのOSで資格情報を上限未満のチャンクに分けて保存する。読み出し先を示すマニフェストは全チャンクを保存した後に切り替え、切り替えが成功してから旧世代を削除する。従来の単一エントリは読み出せる。

署名の検証には依存グラフに含まれる`ring`を直接使う。ライセンスはApache-2.0とISCであり、RSA署名と乱数生成を既存のライブラリに任せる。音声処理には使用しない。

## モデル一覧と推論

通信先を`https://api.openai.com/v1`に固定し、保存済みのエンドポイントを無視する。OAuthと推論のHTTPリダイレクトは拒否する。モデル一覧は`visibility: "list"`だけを受け取った順に表示する。推論は`POST /v1/responses`に`store: false`、`stream: true`、履歴の配列、`instructions`を送る。過去の応答IDや`max_output_tokens`など、[プレビューで未対応のフィールド](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)は送らない。function toolは`{type: "namespace", name, description, tools: [...]}`にまとめる。形式は[Responses APIリファレンス](https://developers.openai.com/api/reference/resources/responses/methods/create)と[名前空間の公式例](https://developers.openai.com/api/docs/guides/function-calling#defining-namespaces)に従う。

`response.completed`を成功とし、失敗、中断、未完了、ストリーム開始前の拒否を区別する。エラーは既知のコードとHTTPステータスをもとに分類し、生の本文を画面へ渡さない。ツール名と引数は応答全体を検証するまで公開しない。429や503を自動再送せず、APIキーや別の課金経路へ切り替えない。

## 利用者への表示

設定でサインイン、許可の追加、サインアウトを操作する。ChatGPT側の認可を済ませ、ChatGPT planを選んで送信する。Float DAWは別のクラウド送信同意を求めない（[ADR-0127](0127-partner-cloud-send.md)）。プラン利用を初めて許可したときだけ案内を表示する。利用中はPartnerの入力欄付近に課金経路とManage usageを表示し、上限に達した場合はManage usageを主アクションにする。

## 採用しなかった案

- Codex app-server経由: 内蔵Partnerのルーターと編集ループだけを使うため、追加のエージェントプロセスを起動しない。
- 複数アカウント: 1つの登録を選択する要件だけに絞り、ワークスペースや資格情報を切り替える画面を持たない。
- WebSocket: HTTPのストリーミングで完結し、接続に紐付く応答IDや再接続の管理を加えない。

## 参照

- [登録とサインイン](https://developers.openai.com/siwc/token-sharing-open-source/sign-in)
- [IDトークンの署名検証例](https://developers.openai.com/siwc/website)
- [アカウントとセッション](https://developers.openai.com/siwc/token-sharing-open-source/profiles-and-sessions)
- [エラーと復旧](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery)
- [UI/UXガイドライン](https://developers.openai.com/siwc/ui-ux-guidelines)
