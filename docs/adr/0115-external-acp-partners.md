# ADR-0115: 外部ACPエージェントをPartner画面から使う

- 状態: 採用
- 日付: 2026-10-19

## 目的

利用者が契約しているCodex、Claude Agent、Antigravity、OpenCodeを、Float DAWのPartner画面から使えるようにする。認証と課金は各エージェントが管理し、Floatは会話と制作操作の接続を担当する。

## 実行方式

Partner画面で内蔵Partner、Codex、Claude Agent、Antigravity、OpenCodeを選ぶ。会話と接続は方式ごとに分け、実行中の切り替えを禁止する。内蔵Partnerのモデル呼び出しループに外部エージェントを入れず、外部側の実行ループとACP v1で通信する。

Rust側が、ローカルバイナリまたは固定したnpmパッケージを起動する。npx利用時の初回取得にはNode.jsとnpm、ネットワークが必要である。FloatにはClaude Code、Codex、Antigravity、OpenCode本体の改変物を同梱しない。

- Codex: `@agentclientprotocol/codex-acp@2.2.2`
- Claude Agent: `@agentclientprotocol/claude-agent-acp@0.93.0`
- Antigravity: `@bamoo456/antigravity-acp@0.1.1`（Google公式のACPサーバーバイナリ `agy_acp_server.par` / `agy_acp_server.exe` または `antigravity-acp` を設定フォルダー・ユーザー設定・Zedレジストリキャッシュ・PATH等から優先探索。Linux実行時は `--uid=` を付与）
- OpenCode: `opencode-ai@1.19.3`（ローカルの `opencode` / `opencode.exe` バイナリがあれば優先して `acp` 引数で起動、なければ npx フォールバック）

ACPの改行区切りJSON-RPCを扱い、フレーム、イベント数、入力サイズに上限を設ける。通信とプロセスは専用の非RTランタイムで管理する。自動操作用の一時ランタイムが終了しても接続を維持する。

## 認証

ACPでは利用者が「接続」「送信」を操作することを接続・依頼送信の意思表示とし、別の同意チェックやクラウド送信警告は置かない。接続要求に`cloud_consent`は不要。旧クライアントがこのフィールドを送っても、その値は接続の可否に使わない（[ADR-0127](0127-partner-cloud-send.md)）。破壊的変更の承認、エージェント自身のツール実行許可、認証は変更しない。ACPの初期化応答にある認証方法を画面へ表示する。認証方式や利用枠をFloatで作り直さず、アダプターの認証を使う。

CodexのChatGPTログインはエージェントが進める。Claudeの端末認証は同じアダプターの起動引数に、通知された認証用引数を加えてPTYで実行する。画面には端末出力と入力欄を表示する。正常終了後はACP接続を作り直す。停止・切断とログインの完了が重なった場合も、停止済みの接続を復活させない。

認証情報は各エージェントが管理する。Floatの設定や会話ログにキーやログインコードを保存しない。ログイン端末の出力は画面内の一時状態に置き、ログイン終了時に消す。認証方式による課金先の違いはエージェントの設定に従う。サブスクを使う場合はChatGPTまたはClaude Subscriptionを選ぶ。

## 制作操作と権限

ACPセッションには、接続専用の認証付きloopback MCPサーバーを渡す。公開する操作は共通Agent APIの許可リストから選び、それぞれのJSON Schemaを個別のMCPツールとして公開する。変更は既存のToolApiとCommandBusを通り、revision検査、一括反映、履歴を保つ。

各依頼にrun IDとUndoグループを割り当てる。Draftの所有者はGUI側に保ち、利用者が既存のDraft画面で採用できるようにする。外部エージェントには承認証票の発行・消費、Draftの採用、Undo/Redoの操作を公開しない。[ADR-0132](0132-reversible-edits-need-no-approval.md)により、削除や差し替えなどUndoで戻せる編集を、付与された実行権限の範囲で直接反映できる。Undoで戻せない変更には、利用者がFloatで承認するDraftを使う。

ACPのツール実行許可は、エージェント自身のツールを実行する許可である。DAWの破壊的変更への承認を兼ねない。モデルの返答、ツールのタイトル、終了理由も、DAWの変更や検証が成功した証明にはしない。

制作操作は依頼の実行中だけ受け付ける。停止は実行中の操作との順序を確定してから新しい操作を拒否し、ACPキャンセルと切断を行う。すでに反映した編集は履歴とUndoに残す。

## ファイルと端末

エージェントの作業フォルダーは、設定フォルダーの`acp-workspaces/<プロジェクトのhash>/<エージェント種別>`に置く。元のプロジェクトの保存先は渡さない。Unixでは専用フォルダーを所有者だけが読み書き・移動できる権限にする。ACPクライアントのファイル読み書きと一般端末機能は公開しない。エージェント自身のツールが要求する実行許可は利用者に提示する。

専用フォルダーはOSのsandboxではない。利用者がエージェントの内蔵ツールへ許可した操作には、そのエージェントのsandboxと設定が適用される。FloatのMCPに対する権限と、OS上のファイルアクセスを区別する。

## 対応範囲

外部エージェントの編集対象は曲全体である。作曲・編曲・Mixの共通操作と、同梱音源・ドラムキットのロードを公開する。内蔵Partnerの選択範囲制限と編集後の自動測定は、この接続からは実行しない。測定には共通APIの音声解析とプレビューを使う。ACPの終了理由は会話の終了として扱い、音声の合格判定には使わない。

会話画面はアプリ実行中の表示を保持する。接続先が`session/list`と`session/load`に対応する場合、同じプロジェクトとエージェントの履歴を選び、接続先から会話を再取得する。対応していない機能は画面で有効にしない。画像・音声の応答は種類と容量を検査して表示する。

## 依存関係

`rmcp`を既存と同じ版でdesktopへ追加し、型付きMCPサーバーを構成する。`portable-pty` 0.9（MIT）を端末認証に使う。Tokioのprocessとio-util機能を有効にする。いずれも非RTのACP接続内だけで使い、音声コールバックへ持ち込まない。

## 参照

- [ACP v1](https://agentclientprotocol.com/protocol/v1/overview)
- [ACP端末認証](https://agentclientprotocol.com/protocol/v1/authentication)
- [Zedの外部エージェント](https://zed.dev/docs/ai/external-agents)
- [Claude Codeの製品組み込み条件](https://code.claude.com/docs/en/legal-and-compliance)

## 会話画面とモデル選択

接続後の認証方法はアカウントメニューへ収め、会話画面には接続状態とモデルの選択を置く。モデル一覧をFloat側で固定せず、ACPの`configOptions`から`category: model`のselectを読み、`session/set_config_option`で変更する。カテゴリを省略するエージェントは`id: model`を使う。選択肢と現在値は応答と`config_option_update`で同期する。接続先がモデルを公開しない場合は既定値で動作する。

ホストはセッションで広告されたモデルの値だけを受け付ける。接続先が広告したselect型の設定を、モデル・推論設定・モードの選択へ使う。権限カテゴリの設定は拒否する。接続先のモードを変えてもFloatの編集権限や破壊的変更の承認を変更しない。モデル変更もプロンプトと同じbusy境界で直列化し、失敗時は直前の選択を維持する。

会話のレイアウトと作業の縦型進捗表示を内蔵・外部で揃え、対象ピッカーは置かない。内蔵Partnerの依頼も曲全体を参照する。対象は依頼文で伝え、編集時のCommandBus検証とrevision検査は保つ。

参照: [ACP Session Config Options](https://agentclientprotocol.com/protocol/v1/session-config-options)。

## 作業内容と結果の表示

FloatのMCPディスパッチャーは、各呼び出しの開始と終了を接続の上限付きイベント列へ送る。画面には操作の種類、対象、音源、小節、ゲイン、実行後の曲のトラック数・音符数を表示する。展開した詳細には、そのツールが返したrevisionと、読み取り時点のrevisionを区別して表示する。失敗時も、すでにコミット済みならその事実を保持する。

入力は表示用フィールドに限定し、ファイルパス、音符列そのもの、秘密情報、レンダーのPCMを進捗へ転送しない。ACP側の同じMCP呼び出しと内部の許可レビューは重ねて表示しない。エージェントの文章を解析して架空の成功や結果を作る方式は採用しない。

`get_agent_tool_schema`で調べられる範囲も公開した操作に限定する。`get_agent_tools`による全操作の列挙、任意ファイルの読み込み、承認証票、Draftの採用、Undo/Redoは公開しない。追加した音楽操作も共有Agent APIのprincipal、CommandBus、revisionと破壊的変更の検査を通す。

## 共通UIとコマンド候補

内蔵PartnerとACPはComposer、メッセージ枠、活動timelineを共有する。ACPの計画、ツールの進捗と結果、取り込み・書き出しの終了結果を共通の表示へ変換する。処理が終わったことと、音楽的な品質を確認したことは分ける。

スラッシュコマンドは`available_commands_update`の候補、説明、引数ヒントを表示する。接続先から更新された候補を使い、選択したコマンドは先頭に別の説明を付けず、通常のpromptとして送る。

制作記録、長い依頼のUndo、音色とトラック構成の再利用は[ADR-0116](0116-agent-production-library-and-traces.md)に従う。

## プラグインエディターの表示結果

`open_plugin_editor`は共通Agent Adapterからdesktop shellの既存エディター処理を呼び、表示処理の結果を同期して返す。Reactのpollイベントに表示を委ねる方式では、要求の受理後に画面が開けなくてもエージェントへ失敗を返せず、同じインスタンスの再表示も抑止されるため、この方式を使わない。headlessでは表示不可を返す。

結果にはnative／generic、UUIDを含む一意なタイトル、トラック名とinsert位置、実際に起動したホストのPIDとexecutable、macOSのapp bundle pathを含む。ホストの略称をアプリ名として推測せず、返されたapp bundle pathでcomputer useの対象を選ぶ。Floatの画像取得・入力ツールを使い、新しいスクリーンショットで対象を確認する。接続先独自のcomputer useを使う場合は完全なタイトルで対象を選ぶ。表示処理の成功は、音色選択、状態保存、復元、発音の成功を意味しない。ネイティブ編集のCommandBusとrevision境界は既存のエディター処理を使う。

### Partner内のプラグイン画面操作

`get_plugin_editor_snapshot`と`plugin_editor_input`を共通Agent APIとACPの許可リストへ追加する。GUIランタイムだけがネイティブエディターのコントローラーを登録する。macOS 14.4以降のScreenCaptureKitで子プロセス自身のウィンドウを取得し、最大1280px・512KiBのPNGをMCPのimageブロックとして渡す。画像はトレースから除外する。任意のデスクトップ座標や外部アプリを指定するAPIは追加しない。

入力はExecuteSafe、インスタンス、セッション、revision、画面サイズ、120秒の有効期限と1回の使用に束縛する。既存のネイティブジェスチャー監視とCommandBusを使い、操作後は新しい画像を要求する。headless、汎用エディター、未対応OSは利用不可を返す。画像のbase64符号化には既存依存と同じMIT/Apache-2.0の`base64`をdesktopの直接依存へ追加し、非RTでのみ使用する。

WindowsではWindows Graphics Captureの`CreateForWindow`で所有HWNDだけを指定し、D3D11のBGRAフレームからDPIを考慮したクライアント領域を取り出す。入力は所有GUIスレッドの子HWNDと、そのフォーカス中のコントロールへ送る。GPU描画を取得できないGDIの`PrintWindow`や、別アプリを含むデスクトップ切り取りへはフォールバックしない。Windows専用依存として既存の`windows` 0.61とPNGに限定した`image` 0.25を直接指定する。いずれもMIT/Apache-2.0で、D3D11・WinRT・PNG処理は非RTに限定する。

ACPの受信フレームは4 MiBを上限とする。Claude Agent 0.93は画像を`rawOutput`と`content`の両方へ含めるため、512 KiBのPNGもbase64化と二重化で1 MiBを超える。画像生成側の512 KiB上限は保ち、通信側に二重化とメタデータの容量を確保する。ツール通知からpollキューへ渡す情報はID、タイトル、状態、重複表示を防ぐserver名に絞る。画像はMCP応答でエージェントへ渡し、画面表示に使わないコピーをキューやトレースへ残さない。操作の入力・結果は既存のFloatディスパッチャーが記録する。

SDKなしのWindowsビルドでも、native view callbackは`float-vst3`のRust Adapter経由で呼ぶ。sandboxからC++シンボルを直接参照せず、SDKのstubへ到達できるようにする。これをWindowsのリンクとCIのdegradeテストで検査する。

## 入力欄と切断からの復帰

入力欄には依頼文、モデル、送信ボタンを置き、モデル以外の設定は歯車メニューへ収める。依頼文は2行から内容に合わせて伸ばし、132pxを上限とする。送信して空になったら高さも戻す。設定変更と依頼の送信は同じbusy境界で直列化する。

処理中と切断後も依頼文を編集できる。送信は認証済みの接続があり、処理中でない場合だけ受け付ける。次の依頼を自動送信せず、下書きとして保持する。

切断状態には再接続ボタンを置く。再接続は以前の接続を閉じ、利用者の再接続操作によって接続を作り直す。接続先がloadまたはresumeに対応していれば直前の会話を復元する。loadでは接続先が再送する会話を表示し、resumeではアプリ内に保持した会話を表示する。対応がなければ新しい会話になったことを知らせる。pollの失敗も切断として扱い、送信を止めて再接続を案内する。

制作依頼の`session/prompt`には時間の上限を設けない。長い依頼も接続先の終了応答を待ち、利用者の停止または接続終了で中断する。初期化と設定・履歴の取得などの制御RPCには待ち時間の上限を保つ。これは[ADR-0110の期限](0110-partner-harness.md)と同じ方針である。

ストリーミングの文章は、直前のメッセージを複製してから追記する。Reactが状態更新を再実行しても同じ結果を返し、過去の描画と会話復元用の履歴を書き換えない。
