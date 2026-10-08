# 共通制作Agentガイド

このガイドは、内部Partner、GUI制作パネル、外部MCP/bridge/headless Agentが共有する制作操作面の使い方を示す。
設計判断は[ADR-0109](../adr/0109-shared-production-skills-api.md)、無人受け入れ経路は
[エージェント検証ガイド](agent_verification_guide.md)を参照する。

## Skillから始める

`get_agent_tools({})`で実装済み操作を確認し、LLMの初期コンテキストには操作名・概要だけを渡す。
`get_agent_tool_schema({"method":"execute_commands"})`などで必要な引数スキーマを取得する。次に
`list_production_skills({})`で安定ID・version・子Skill・hashを得て、入口の
`read_production_skill({"skill_id":"production"})`を読む。必要に応じてcomposition、arrangement、
sound-selection、evaluation、mixing、deliveryの本文も読む。各本文はfrontmatterを含むMarkdownで、相対リンクもある。
IDはファイルパスではなくregistry IDであり、未知IDは拒否される。Agentが本文を読み替えて独自の権限を推定してはならない。

制作は一度きりのMIDI配置ではない。現状把握と目標・制約の記録から始め、セクション構成、トラック役割、
リードと伴奏の優先度、音域、密度、音色、ダイナミクス、空間を検討する。構造や音域の競合は編曲で、
必要なアタック/持続/ノイズ等の性格は音色選択で、音量・スペクトル・ダイナミクス・定位・残響の問題はMixで扱う。
必要なら前段へ戻り、修正後は該当区間と全曲を測定し直す。

## 状態を取得し、根拠を分ける

まず`get_capabilities`、`get_project_overview`、必要な`get_track_detail`/`get_history`と
`get_command_schema`を呼ぶ。利用可能なpluginや操作は実際のcapability/schemaで確認し、Skillの記述だけから
存在を推測しない。音声評価には`analyze_audio`、`analyze_project`、`render_preview`、
`compare_preview`を用いる。結果のtarget、project revision、sample range、tap point、sample rate、
render fidelity、truncated、missing plugin、RT drop/xrun等を保持する。

記録は次の種類を分ける。

- **測定事実**: 対象・条件・単位つきの値。例: 指定chorus範囲のmaster renderでlow-mid band energyが増えた。
- **仮説**: 測定と構造から考えられる原因。例: 同時発音するbass/padがleadの明瞭さを損なっている可能性。
- **聴感判断**: 実際に聴取できた経路からの印象。測定値だけから聴感を主張しない。

MIDIノートの音域は、音声信号のスペクトルではない。重なる周波数帯はmaskingそのものの証明ではない。
track soloとfull mix、処理前後のtap、区間と全曲を混同せず、比較は同じ条件で行う。
機器出力や室内音響が未計測なら、デジタルrenderの外側を評価済みと扱わない。

## 変更を段階化し、一部だけ採用する

少数の関連Commandを`propose_commands`でdraft化し、preview/compareして採用できる。
複数の案を残す、または目的ごとに部分採用しやすくする場合はproduction sessionとwork branchを使う。

1. `create_production_session`でユーザーgoalと明示制約を作り、`update_production_session`でplan、
   使用Skill version、判断・測定・進捗recordを更新する。recordsはboundedな要約、revision/reference、測定JSONの`evidence`を記録する場所で、
   巨大な会話 transcriptの代替ではない。
2. `create_work_branch`で現在のproject revisionを指定する。`apply_branch_commands`は目的ラベル付きの
   atomic Core Command groupを追記する。branch全体の上限は64 Commands、branch/project双方のexpected revisionが必要。
   `depends_on`に既存change IDを指定すると、音楽上の明示的依存も保存できる。
3. `get_work_branch`でchange IDとdepends_onを読み、`select_branch_changes`で必要変更のdependency closureを確認する。
   `render_work_branch`は同じbase revisionの限定rangeで選択変更のpreviewと測定を返す。
4. `merge_work_branch`に採用するchange IDsを指定する。依存変更はbackendが追加し、現project revisionとbranch revisionを
   再検証した後、選択されたCommand群を一括でmergeする。空の選択や依存不整合等はAPI/Core validationに従う。
   古いrevisionなら読み直して再構成し、force適用しない。

この設計は変更目的ごとの選択を支援するが、あらゆるCommandを完全に独立した単位へ分割できる保証ではない。
依存関係を含む採用結果をUI/Agentが明示し、branch previewを比較材料にする。

## 権限とcommit

編集を含むoperationは認証principalのgrantに従う。`ReadOnly`と`ProposeOnly`は状態読み取りや候補作成に利用できるが、
直接commit権限を持たない。`ExecuteSafe`が付与されたprincipalは、権限内の編集を共通APIからCommandBusへ送り、
プロジェクト本体へ反映できる。transportがMCP/headlessであることだけを理由に、能力を固定して変えない。
grantは暗黙の無制限許可ではない。agent sessionのuser request/selection scope、capabilityとcommand validationに従う。

BatchはCoreで検証され、失敗時に途中まで適用されない。直接編集・branch mergeともbase revisionを指定し、競合時は再取得する。
破壊的draftには`request_draft_confirmation`で正確な差分と5分有効のsingle-use receiptを取得し、
必要な明示承認を経て`confirm_draft`を呼ぶ。receiptはruntime、revision、draft本文hashに束縛され、使い回しや内容変更は拒否される。
このreceiptは人間のクリックを証明しない。Agentはモデル生成の`confirmed`値で代用せず、ユーザーの承認操作が必要な経路では
UI等から返されたreceiptなしに確認操作を発行しない。undo/redoもrevision-bound history confirmationを使う。
保存、履歴、Undo/redoは共通APIの操作を利用し、実際の結果を確認する。`save_current_project`はGUIと同じ保存処理を呼び、
`.floatproj`への再packも行う。session/branchだけを更新した場合も保存対象となり、再起動後に保持される。
単一ファイルでは制作記録だけの変更も未保存として表示し、制作パネルの操作/更新で同一revisionの表示を再取得する。

セッションと作業ブランチはProjectルートの`production-state.json`へ保存され、`.floatproj`にも含まれる。
現在は部分merge後の残り変更を自動rebaseしない。本体revisionが進んだbranchはstaleとなるため、
新しい本体を取得して新しいbranchで残りの変更を再検証する。古い状態へ無条件で再適用しない。

## 音声とプラグインの共通経路

`get_plugin_catalog`/`start_plugin_scan`/`get_plugin_scan_status`、`import_media_to_track`/`import_media_new_track`、
`export_audio`、`capture_start`/`capture_stop`/`capture_status`も同じruntime adapterから利用する。
`get_factory_instrument_catalog`と`load_factory_instrument`/`load_factory_drum_kit`、`load_instrument_sample`/`clear_instrument_sample`で
内蔵音色・サンプルを扱う。永続的な変更にはexpected revisionが必要で、実際のprincipalのactor/sourceと権限でCommandBusにcommitする。
`arm_recording`/`start_recording`/`stop_recording`と`inject_midi`も共通操作であり、MIDI入力の無人検証に利用できる。
録音開始応答の`recording_session_id`を停止時に渡す。古いIDによる別の録音の停止は拒否され、
commitに失敗したtakeの再試行でも同じIDを使う。
`recording_inputs`、`get_runtime_state`、各meter/spectrum、plugin editorの状態は同じruntimeから取得する。
機器・pluginが存在しない場合のdegradeは、GUI/headlessの別ではなく実行環境に基づく。

import/exportは非同期であり、開始応答のpendingは完了を意味しない。`get_import_status({"job_id":"..."})`や
`get_export_status({})`でterminal状態を確認する。内部Partnerもpendingのまま制作完了とは報告しない。

`analyze_audio_file({"path":"out.wav","kind":"full","range":{"start_sample":0,"end_sample":48000}})`は
capture/export済みWAVも共通APIで数値化する。PCM 8/16/24/32-bitとfloat32に対応し、最大60秒かつ
16,777,216サンプルまで部分読みする。元フレーム数・解析範囲・sample rate・truncatedを確認し、
任意のWAVの測定を現在プロジェクトのrevisionに自動的に結びつけない。

共通APIのpreviewはPCM配列を省き、測定値・source revision・audio framesを返す。音声はexport/captureで
明示的なファイルとして取得する。従来のGUI専用A/B previewはPCMを含む経路を保つ。
スタンドアロンの`float-daw --mcp-stdio --project P`も同梱の`float-desktop`をheadless起動して同じruntimeへ接続する。
既存runtimeがあれば接続し、stdio自身が起動したruntimeのみ終了時にshutdownする。
Windowsでは同梱`floatctl`のautomation経路を使う。低機能のengine-only fallbackへ切り替えない。

開発時は`cargo build -p float-desktop -p float-tools --bins`で共有runtimeとCLIを揃えてから、
`cargo test -p float-tools --test mcp_stdio`または`python3 scripts/shared_production_accept.py --keep`を実行する。
制作パネルの「更新」で、外部Agentが追加・更新したsession/branchを再取得できる。

## 一つのチャット画面で制作する

Partnerのチャットへ作曲・編曲・音色選択・Mixなどを依頼する。進捗、編集結果、測定の報告は同じ会話に表示する。
Partner内の会話・提案・制作タブを切り替える必要はない。入力欄は画面下部に残り、会話と候補・制作記録は一つの領域でスクロールする。

- 「提案」を開くと、従来のdraftの変更選択、preview、採用、Undoを扱える。会話内の提案リンクも同じ画面で候補を開く。
- 「制作」を開くと、制作sessionの目標・計画・判断/測定記録、目的ごとのwork branchの候補選択、render、部分採用を扱える。
  Skills本文は必要なときに展開する。内部Partnerが作成したsessionは、その実行結果から選択して表示する。
- AI実行後はcore revisionが変わらない場合も制作記録を更新する。外部Agentによる変更は「制作」内の「更新」で再取得する。
- provider未設定でも候補・制作記録を閲覧・操作できる。チャットによるLLMへの依頼にはprovider設定が必要である。

## 内部Partnerの実行と完了判定

内部Partnerは同じcatalog/Skillsを使い、操作結果を再読しながら最大24 steps / 120 KBの範囲で進める。
初回および再取得したカタログは会話内で操作名・概要・必須引数・CommandKindへ要約し、個別schemaを必要時に取得する。
完全なカタログはrun artifactに残し、数値測定やその他のtool resultを一律に要約しない。
音色変更・録音・Command commit後には古い測定を無効にし、完了時に現在のproject revisionとfull-mix解析のrevisionを照合する。
これは解析した区間の信号評価であり、全曲を解析した保証ではない。未計測・低fidelity・競合時は音声未確認として報告する。
自分が開始した録音中は完了できず、停止・上限・キャンセル時にはその録音と試奏をbest-effortで終える。
別の実行が開始した録音の停止は拒否する。cleanupが失敗した場合も結果と未完了状態を保持し、成功扱いしない。

## Jevを使う場合

内部PartnerのJev Skill routingは任意の高速化である。設定でJevを有効化しcloud consentがある場合のみ、現在のpromptと
production root Skillおよび候補Skill本文をTypeSafe/Jevへ送って次のSkillを選ばせる。Skill routing APIはproject stateや
production sessionを含めず、contextは120 KB以下、呼出しtimeoutは最大8秒。エラー、低confidence、候補外IDは通常のLLMが
同じindexを読み選択する経路へfallbackする。

Skills本文は製品に同梱された公開制作指針であり、Jevへ渡す経路ではユーザーpromptとともにクラウドへ送信される。
promptに個人情報・機密・未公開内容を含める場合は既存のconsent設定と送信内容を考慮する。無効時はJev呼出しをしない。
この説明はJevへの送信をすべてのAgent/operationに拡張するものではない。別のJev routing/answer経路は当該設定と実装上の
context選択に従い、不要なproject contextを送らない。

## 共通面の現状と制限

共通operation catalog、共有Skills、内部Partnerの共有API利用、production session/work branch操作、MCP/bridgeからの
共通operation呼び出しが実装されている。一方、従来のTauri IPC、MCP tool、floatctl command等の全操作を共通operationへ
移し替えたわけではない。接続するたびに`get_agent_tools`と`get_capabilities`を確認し、実装済みoperationのみ利用する。

現在の分析結果は、Float DAWのプロジェクト構造やレンダーされたデジタル信号に基づく。実際のスピーカー/部屋の音響、
全外部pluginの完全な再現性、音楽的な満足度を数値だけで保証するものではない。未知・未計測・fidelity warningは
判断材料と一緒に記録し、未確認を成功と表現しない。
