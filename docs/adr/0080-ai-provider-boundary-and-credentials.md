# ADR-0080: AI provider、提案経路、認証情報の境界

- 状態: Task 0080の範囲で採用

## 背景

当時のdesktopは、一部のkeywordから固定の`Batch`を作っていた。一方、AIが利用する編集経路として、Action Registry、プロジェクト スナップショット 問い合わせ、スキーマ検証済み`Batch`、process内共有draft、プレビュー、履歴、Undoが既にあった。同じTool APIはMCP stdio、常駐ブリッジ、認証済みloopback HTTP経由で外部Agentにも公開されている。

model providerを追加しても別の編集経路を作らず、credentialをプロジェクト、settings JSON、履歴、prompt、log、WebViewの永続storageへ保存しない。

## 決定

1. **Provider接続を非RT層へ置く。** HTTP clientは交換可能な`AiProvider`境界の内側にdesktopのnon-RT layerで実装する。OllamaとLM StudioはOpenAI互換アダプターを共有し、Geminiは`generateContent` API アダプターを使う。
2. **Providerの出力を提案として検証する。** Providerは説明文とスキーマ制約付きproposal tool callを返せる。提案`Batch`はデシリアライズ後、`ActionSource::Ai`を付けて既存の同一プロセス内 `ToolApi`へ渡す。Provider response自体はコミットしない。プレビュー、計画の部分編集、採用、却下、古い base処理、Undoは既存の採用経路を使う。
3. **回答前に要求種別と必要contextを選ぶ。** 型付きrouterはconversation、project-aware answer、editable proposal、clarificationのいずれかを選び、必要最小限のcontext sliceも選択する。利用者がJevを有効にし、認証情報を設定した場合はTypeSafe Jevを優先する。それ以外では選択されたanswer providerがJSON-only routing passを行う。通常会話とclarificationではプロジェクト contextや編集能力を読み込まない。routing結果の信頼度が低いか無効なら、編集能力なしのproject-aware answerへ縮退する。
4. **Provider contextを必要な範囲に制限する。** contextには、routerが選んだ範囲に限り、engine生成プロジェクト summary、選択対象の詳細、timeline構造、プラグイン catalog、Action Registry、Batch スキーマを含められる。audio byteと任意のプロジェクト ファイルは含めない。Batch スキーマを渡すのはeditable proposalの場合だけとし、provider出力は既存のproposal境界を通す。
5. **Provider別に通信先とcredentialを制御する。** local エンドポイントの既定値はOllama `127.0.0.1:11434`またはLM Studio `127.0.0.1:1234`とする。HTTPを許すのはloopback hostだけで、redirectは無効にする。Geminiは公式の`https://generativelanguage.googleapis.com`に固定し、設定画面にエンドポイント欄を置かない。保存済みのエンドポイントがあっても無視し、API keyを別hostへ送らない。Authorization headerは該当providerだけが作成し、redirect先や別provider種別へ転送しない。
6. **Credentialをsecret storeに保持する。** productionではOS credential storeを使う。session-only値を明示的に選んだ場合はprocess メモリだけに保持する。settingsにはprovider種別、エンドポイント、model、Jevの有効・無効を保存し、secretは保存しない。secret wrapperは`Debug`/`Display`で値を伏せ、UIに見せるエラーもsanitiseする。debug buildは、ignore対象の`apps/desktop/.env`から`FLOAT_GEMINI_API_KEY`と`FLOAT_JEV_API_KEY`を読む開発用代替処理を使えるが、release buildでは使わない。
7. **会話履歴とプロジェクト 状態を分ける。** 会話履歴はapplication 状態として扱い、プロジェクト 状態には保存しない。requestはキャンセル可能でタイムアウト上限を持つ。provider不在、credential無効、レート limit、不正JSON、スキーマ違反ではAI requestだけを無効にし、通常のプロジェクト編集、audio、MCPを止めない。OpenAI互換providerは利用者向けのtext deltaを会話へstreamする。tool call名と引数はresponse全体を検証するまで非公開とする。
8. **MCP接続情報の表示と権限を分ける。** External MCPは既存トランスポートと起動単位付与権限を使う。desktopはエンドポイント表示、トークン発行/revoke、client設定のコピーを提供できるが、別applicationの設定を書き換えない。配布desktop executableは`--mcp-stdio --project PATH`を開発用`float-daw` binaryと同じstdio launcherへ渡し、Claude Desktopへコピーする設定が実際に同梱されるexecutableを指すようにする。

内蔵PartnerのChatGPTプラン対応とOAuth資格情報は[ADR-0126](0126-chatgpt-plan-provider.md)に従う。

## 現行の権限契約（ADR-0109による更新）

Task 0080当時の「外部MCPは`ProposeOnly`」「採用はtrusted UIだけ」という規則は、[ADR-0109](0109-shared-production-skills-api.md)で更新された。現在はトランスポートではなく、認証済みの主体に付与された権限で認可する。外部の主体にも`ExecuteSafe`を付与でき、許可された編集はCommandBus経由でプロジェクト本体へ反映できる。`ReadOnly`と`ProposeOnly`では編集をコミットできない。

Providerの応答が編集を直接コミットしないという規則を維持する。編集は`ToolApi`とCommandBusによる検証、リビジョン検査、権限判定を経て、アトミックにコミットし、履歴とUndoに記録する。破壊的な操作には、対象リビジョンと正確な内容に結び付いた一回限りの明示的な承認が必要である。モデル出力内のbooleanや`confirmed`値は承認として扱わない。詳細はADR-0109を参照する。

## 最小実装範囲

Task 0080の完了には、OpenAI互換local provider一つとGeminiが同じ境界で実provider callを実行し、スキーマ検証済みresponseを既存draftへ変換し、採用とUndoを行えることが必要だった。さらにMCP接続画面から利用可能なendpoint/stdio設定を取得し、付与権限をrevokeできることを求めた。settingsだけ、またはchatだけの実装では完了としない。

## 理由

provider追加を既存の編集APIとproposal経路に接続し、credentialやmodel出力にプロジェクトを書き換える権限を持たせない。通信障害がDAWの通常機能へ波及しない境界を保つ。

## 影響と検証

- local mock serverでmodel一覧、成功、タイムアウト、キャンセル、429/5xx、不正出力、スキーマ拒否、secret redactionを検証する。
- Task 0080当時の検証は、providerが`ProposeOnly`を迂回できないことを確認した。現在の認可動作はADR-0109に従う。base revision検査、CommandBus 検証、draft処理、Undoは引き続き適用する。
- MCP統合は外部proposalの可視性と、Bearer トークンをコミット済み文書・logへ出さないことを検証する。
- local providerの失敗やGemini credentialの欠落時も、通常のDAW起動、save/reopen、編集テストを通す。
