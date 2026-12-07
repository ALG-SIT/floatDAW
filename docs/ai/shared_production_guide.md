# 共通制作Agentガイド

このガイドでは、内部Partner、GUI制作パネル、外部MCP／bridge／headless Agentが共通の制作操作APIを使う方法を説明する。
設計判断は[ADR-0109](../adr/0109-shared-production-skills-api.md)、無人受け入れ経路は
[エージェント検証ガイド](agent_verification_guide.md)を参照する。

## Skillから始める

`get_agent_tools({})`で実装済みの操作を確認し、LLMの初期コンテキストには操作名と概要だけを渡す。
`get_agent_tool_schema({"method":"execute_commands"})`などで必要な引数スキーマを取得する。次に
`list_production_skills({})`で安定ID・version・子Skill・hashを取得し、入口となる
`read_production_skill({"skill_id":"production"})`を読む。必要に応じてcomposition、arrangement、
sound-selection、evaluation、mixing、deliveryの本文も読む。各本文はfrontmatterと相対リンクを含むMarkdownである。
IDはファイルパスではなくregistry IDであり、未知のIDは拒否される。Agentは本文を独自に読み替えて権限を推定してはならない。

制作は一度きりのMIDI配置ではない。現状把握と目標・制約の記録から始め、セクション構成、トラック役割、
リードと伴奏の優先度、音域、密度、音色、ダイナミクス、空間を検討する。構造や音域の競合は編曲で、
必要なアタック／持続／ノイズなどの性格は音色選択で、音量・スペクトル・ダイナミクス・定位・残響の問題はミックスで扱う。
必要なら前段へ戻り、修正後は該当区間と全曲を測定し直す。

## 状態を取得し、根拠を分ける

まず`get_capabilities`、`get_project_overview`、必要な`get_track_detail`／`get_history`と
`get_command_schema`を呼ぶ。利用可能なプラグインや操作は、実際のcapability／schemaで確認し、Skillの記述だけから
存在を推測しない。音声評価には`analyze_audio`、`analyze_project`、`render_preview`、
`compare_preview`を用いる。結果に含まれる対象、project revision、sample range、tap point、sample rate、
render fidelity、truncated、missing plugin、RT drop／xrunなどの情報を保持する。

`analyze_project` の `short_term_series` は、レンダーしたミックスの短期ラウドネスを
3秒窓で測った時系列である。`first_frame` はレンダー開始から最初の窓の中心までのフレーム数、
`interval_frames` は測定点の間隔を表す。`values` は最大480点で、測定値のない点は `null` になる。
3秒未満の範囲や旧版の分析結果ではフィールドを省略する。
デスクトップの「分析」では、この時系列にセクション名を重ね、マーカーで区切ったセクションのうち、
他のセクションとの差が3 LU以上ある区間を最大1件示す。区間を押すと、その範囲をループ再生する。


記録は次の種類を分ける。

- **測定事実**: 対象・条件・単位つきの値。例: 指定範囲のmaster renderで低中域のenergyが増えた。
- **仮説**: 測定と構造から考えられる原因。例: 同時発音する低音とpadがleadの明瞭さを損なっている可能性。
- **聴感判断**: 実際に聴取できた経路からの印象。測定値だけから聴感を主張しない。

MIDIノートの音域は、音声信号のスペクトルではない。重なる周波数帯だけでは、マスキングの証明にならない。
track soloとfull mix、処理前後のtap、区間と全曲を混同せず、同じ条件で比較する。
機器出力や室内音響が未計測なら、デジタルrenderの外側まで評価したと扱わない。

## 変更を段階化し、一部だけ採用する

関連するCommandを少数ずつ`propose_commands`でdraft化し、preview／compareして採用できる。
複数案を残す場合や、目的ごとに一部を採用する場合はproduction sessionとwork branchを使う。

1. `create_production_session`でユーザーの目標と明示制約を作り、`update_production_session`で計画、
   使用Skillのversion、判断・測定・進捗記録を更新する。recordsには長さを制限した要約、revision／reference、
   測定JSONの`evidence`を記録する。長大な会話 transcriptの保存先には使わない。
2. `create_work_branch`で現在のproject revisionを指定する。`apply_branch_commands`は目的ラベル付きの
   Core Command群を不可分な単位として追記する。branch全体の上限は64 Commandsで、branchとproject双方のexpected revisionが必要。
   `depends_on`に既存change IDを指定すると、音楽上の明示的な依存関係も保存できる。
3. `get_work_branch`でchange IDとdepends_onを読み、`select_branch_changes`で必要な依存変更を含む選択範囲を確認する。
   `render_work_branch`は同じbase revisionの限定range内で、選択した変更のpreviewと測定結果を返す。
4. `merge_work_branch`に採用するchange IDsを指定する。backendが必要な依存変更を加え、現在のproject revisionとbranch revisionを
   再検証してから、選択したCommand群を一括mergeする。空の選択や依存関係の不整合はAPI／Core validationに従う。
   revisionが古い場合は状態を読み直して案を組み直し、強制適用しない。

この設計は目的に応じた変更の選択を支援するが、すべてのCommandを互いに独立した単位へ分割できるとは限らない。
UI／Agentは依存関係を含む採用結果を明示し、branch previewを比較材料として使う。

## 権限とcommit

編集を含むoperationは、認証済みprincipalに付与されたgrantに従う。`ReadOnly`は状態の読み取りを許し、
`ProposeOnly`は候補の作成を許す。どちらも編集を直接反映する権限は持たない。`ExecuteSafe`を付与されたprincipalは、
許可範囲内の編集を共通APIからCommandBusへ送り、プロジェクト本体へ反映できる。MCP／headlessなどtransportの種類だけを
理由に権限を固定しない。grantは無制限の許可ではなく、agent sessionにおけるユーザーの依頼／選択範囲、capability、
command validationに従う。

BatchはCoreで検証され、失敗時に一部だけ適用されることはない。直接編集とbranch mergeのどちらもbase revisionを指定し、
競合時は状態を再取得する。
[ADR-0132](../adr/0132-reversible-edits-need-no-approval.md)に従い、Undoで戻せる編集は承認なしで反映する。
Undoで戻せないdraftでは`request_draft_confirmation`で正確な差分を示し、有効期間5分の一回限りのreceiptを取得する。
必要な明示承認を経て`confirm_draft`を呼ぶ。receiptはruntime、revision、draft本文hashに束縛され、再利用や内容変更は拒否される。
このreceiptは人間のクリックを証明しない。Agentはモデルが生成した`confirmed`値で代用せず、ユーザーの承認を必要とする
経路ではUIなどが返したreceiptなしに確認操作を発行しない。通常のUndo／Redoでは承認を求めず、対象revisionを検査する。
保存、履歴、Undo／redoには共通APIを使い、実際の結果を確認する。`save_current_project`はGUIと同じ保存処理を呼び、
`.floatproj`を再び単一ファイルへまとめる。session／branchだけを更新した場合も保存対象となり、再起動後に保持される。
単一ファイル形式では制作記録だけの変更も未保存として表示する。制作パネルの操作／更新で同じrevisionの表示を再取得する。

セッションと作業ブランチはProjectルートの`production-state.json`へ保存され、`.floatproj`にも含まれる。
現在の実装では、部分merge後の残り変更を自動rebaseしない。本体revisionが進んだbranchはstaleとなるため、
新しい本体を取得して新しいbranchで残りの変更を再検証する。古い状態へ無条件で再適用しない。

## 音声とプラグインの共通経路

`get_plugin_catalog`／`start_plugin_scan`／`get_plugin_scan_status`、`import_media_to_track`／`import_media_new_track`、
`export_audio`／`export_midi`、`capture_start`／`capture_stop`／`capture_status`も同じruntime adapterから利用する。
`get_factory_instrument_catalog`と`load_factory_instrument`／`load_factory_drum_kit`、`load_instrument_sample`／`clear_instrument_sample`で
内蔵音色・サンプルを扱う。永続的な変更にはexpected revisionが必要で、実際のprincipalのactor／sourceと権限でCommandBusにcommitする。
`arm_recording`／`start_recording`／`stop_recording`と`inject_midi`も共通操作であり、MIDI入力の無人検証に利用できる。
録音開始応答の`recording_session_id`を停止時に渡す。古いIDで別の録音を停止しようとすると拒否される。
commitに失敗したtakeを再試行するときも同じIDを使う。
`recording_inputs`、`get_runtime_state`、各メーター／スペクトル、プラグインエディターの状態は同じruntimeから取得する。
機器・プラグインが存在しない場合の縮退動作は、GUI／headlessの違いではなく実行環境に基づく。
`get_plugin_catalog`は`query`（名前とIDの部分一致）、`role`、`usable_only`で絞り込み、`limit`（既定50、最大200）と
`offset`で分けて返す。`total_matching`と`next_offset`で残りを確認する。結果にプラグインのbundle pathは含めない。

内蔵の物理モデル音源は次の7種類である。`create_midi_part`の`instrument`と`insert_effect`の`plugin_id`には、表の`builtin:`付きIDを渡す。UIの物理モデルエディターは日本語／英語の名前を表示し、カタログと`list_sounds`はレジストリの英語名を返す。

| ID | 英語名 | 日本語表示 | モデル数 |
| --- | --- | --- | ---: |
| `builtin:float.piano` | Float Piano | Float ピアノ | 2 |
| `builtin:float.epiano` | Float Electric Piano | Float エレクトリックピアノ | 2 |
| `builtin:float.pluck` | Float Pluck | Float プラック | 4 |
| `builtin:float.strings` | Float Bowed Strings | Float 弓弦楽器 | 4 |
| `builtin:float.winds` | Float Winds | Float 木管楽器 | 3 |
| `builtin:float.brass` | Float Brass | Float 金管楽器 | 3 |
| `builtin:float.mallets` | Float Mallets | Float マレット | 5 |

`inspect_track`または`get_parameter_metadata`で現在のパラメータと範囲を取得する。`model`は0始まりの選択値で、各音源の範囲に従う。`set_effect_params`、または`execute_commands`へ渡す`set_effect_param` Commandでモデルと音色を変更し、通常の保存処理で保持する。DSPレジストリを元にした実行時メタデータが正であり、外部プラグインのスキャンはこれらの内蔵音源には不要である。

音声の読み込み／書き出しは非同期である。開始応答がpendingでも処理完了とは限らないため、
`get_import_status({"job_id":"..."})`や`get_export_status({})`で終端状態を確認する。内部Partnerもpendingのまま制作完了とは報告しない。
MIDI書き出しは同期で結果を返す。

`analyze_audio_file({"path":"out.wav","kind":"full","range":{"start_sample":0,"end_sample":48000}})`は
capture／export済みWAVも共通APIで数値化する。PCM 8／16／24／32-bitとfloat32に対応し、最大60秒かつ
16,777,216サンプルまで部分読みする。元フレーム数・解析範囲・sample rate・truncatedを確認し、
任意のWAVの測定を現在プロジェクトのrevisionに自動的に結びつけない。

共通APIのpreviewはPCM配列を省き、測定値・source revision・audio framesを返す。音声はexport／captureで
明示的なファイルとして取得する。従来のGUI専用A/B previewではPCMを含む経路を維持する。
スタンドアロンの`float-daw --mcp-stdio --project P`も同梱の`float-desktop`を画面なしで起動し、同じruntimeへ接続する。
既存runtimeがあればそれへ接続し、stdio自身が起動したruntimeだけを終了時にshutdownする。
Windowsでは同梱`floatctl`のautomation経路を使い、機能の限られたengine-only fallbackへ切り替えない。

開発時は`cargo build -p float-desktop -p float-tools --bins`で共有runtimeとCLIを揃えてから、
`cargo test -p float-tools --test mcp_stdio`または`python3 scripts/shared_production_accept.py --keep`を実行する。
制作パネルの「更新」で、外部Agentが追加・更新したsession/branchを再取得できる。

## 一つのチャット画面で制作する

Partnerのチャットへ作曲・編曲・音色選択・ミックスなどを依頼する。進捗、編集結果、測定の報告は同じ会話に表示する。
回答は結論から始め、短い段落で説明する。測定値は質問への回答に必要なものを示し、測定から考えられる原因は文中で仮説として伝える。事実・推測・助言の固定見出しは使わず、手順や比較には必要に応じて箇条書きや表を使う。利用者が形式を指定した場合は、その形式で答える。
Partner内で会話・提案・制作の画面を切り替える必要はない。入力欄は画面下部に残り、会話、候補、制作記録を同じ領域でスクロールできる。

- 「提案」では、従来のdraftに含まれる変更を選び、previewで確認して採用またはUndoできる。会話内の提案リンクからも同じ画面で候補を開ける。
- 「制作」では、制作sessionの目標・計画・判断・測定記録を確認し、目的ごとのwork branchから候補を選んでrenderし、一部を採用できる。
  Skills本文は必要なときに開く。内部Partnerが作成したsessionは、その実行結果から選んで表示する。
- AI実行後はcore revisionが変わらない場合も制作記録を更新する。外部Agentによる変更は「制作」内の「更新」で読み直す。
- providerを設定していなくても候補・制作記録を閲覧・操作できる。チャットからLLMへ依頼するにはproviderの設定が必要である。

## 内部Partnerの実行と完了判定

内部Partnerのハーネスの設計判断は[ADR-0110](../adr/0110-partner-harness.md)にまとめている。

内部Partnerは、プロバイダのネイティブなtool callingで共通operationを呼ぶ。runの開始時に見せるのは、20個以内の進行用ツールと音楽の意図ツールである。それ以外の共通operationは、`find_tools`で検索して追加する。確認・承認、Draftの採用、Undo/Redoは、内部Partnerには見せない。

### 音楽の意図ツール

音楽の意図ツールは共通operationなので、外部のMCP Agentも同じものを使える。

- **読み取り**: `project_summary`、`inspect_track`、`read_notes`、`list_sounds`
- **編集**: `create_midi_part`、`write_notes`、`set_track_mix`、`set_instrument`、`add_effect`、`set_effect_params`
- **対象の指定**: トラックとエフェクトは、名前か、UUIDから作る短縮ID（`t:3f2a`、`fx:91c0`）で指定する。名前が曖昧な場合は候補を返して止まる。
- **ノートの記法**: 1行1ノートで、`小節:拍 音高 長さ 強さ [ch=N]` と書く。小節はプロジェクトの1から数える小節、拍と長さは四分音符単位である。ノートは開始した小節に属し、終わりが指定範囲の外へ伸びてもよい。`read_notes`の出力をそのまま`write_notes`へ戻すと、同じノートになる。
- **検査**: MIDIの値域外、存在しない対象、範囲外への書き込みは拒否する。楽器の音域外、同じ音高の重なり、極端なゲインは、警告として返す。

### 編集の反映

既定では、編集を直接コミットする。1回の依頼のコミットは同じUndoグループに入り、Undo1回で依頼の前の状態に戻る。run中にGUIなどの編集が割り込んだ場合は、連続した区間ごとのUndoになる。その回数は結果に示す。

依頼文が提案やDraftを求めている場合は、Draftモードになる。このモードでは本体へコミットせず、runの開始時のrevisionに対する1つのDraftに変更を積む。run中に本体が変わった場合、Draftを新しい本体へ移さずに止まる。

ユーザーが選択したトラックやクリップがある場合、その範囲の外を変える編集は拒否する。既存の楽器の差し替えやトラック・クリップの削除も、Undoで戻せるため、直接モードでは承認なしで反映する。Undoで戻せない操作は承認待ちのDraftとし、カードの「採用」で承認する。

### 終了と検証

runの終了時は、すべての経路で次の順に処理する。

1. 自分が始めた試奏、録音、読み込み、書き出しを、終了するまで待つか取り消す。
2. 最終状態のミックス全体を測る。編集前後のProjectの差分から、変更したトラックと範囲を求め、範囲を分割して単独で測る。削除したトラックは構造で確認する。Busはその出力を、Masterはミックス全体を測る。Draftの単独測定は`render_preview`に`draft_id`・`expected_revision`・Track targetを渡して提案後だけを測り、全体mixは`compare_preview`で基底と比較する。
3. 終端を決める。

測定は、ピークがクリップに達したか、無音か、ラウドネスが大きく変わったかを、最初の編集の前の値と比べる。各結果には、測定したrevision、範囲、fidelityを付ける。測定の後に本体が変わった場合は、未確認として扱う。

| 終端 | 状況 |
| --- | --- |
| `Completed` | 検証を通った |
| `Partial` | 検証の失敗や未計測、拒否された編集、完了しなかった処理があった |
| `NeedsInput` | 質問や承認を待つ |
| `Failed` | モデルの失敗などで止まった |
| `Cancelled` | ユーザーが止めた |

文脈はトークン数で管理する。古いtool resultは1行の要約に置き換え、`read_observation`で読み直せるようにする。

### 記録

runごとの記録は、アプリの設定ディレクトリの`partner-traces/`にJSONLで残す。制作sessionへの実行記録は、実行の最後にまとめて追記する。

引数が不正な呼び出しには、拒否したフィールドのパス（`field`）と理由（`reason`）を返す。呼び出し側が渡した文字列の値とファイルパスに見える語は、返す前に伏せる。

### 好みの記憶

ユーザーの好みは、アプリの設定ディレクトリの`partner_memory.json`に保存する。

- **候補**: ユーザーが現在の依頼で持続的な好み（「いつも」「この曲では」など）を述べた場合に限り、そのrunで1件だけ作る。
- **反映**: 候補は、Partner画面でユーザーが承認するまでプロンプトに入れない。承認済みの項目も、データとして渡す。権限や現在の依頼は上書きしない。

## Jevを使う場合

内部Partnerでは、必要に応じてJevによるSkill選択で処理を高速化できる。設定でJevを有効にし、認証情報を設定すると、現在のprompt、production root Skill、候補Skill本文をTypeSafe/Jevへ送り、次に使うSkillを選ばせる。Skill routing APIにはproject stateや
production sessionを含めない。contextは120 KB以下、呼び出しtimeoutは最大8秒とする。エラー、confidence不足、候補にないIDが返った場合は、通常のLLMが同じindexを読み、Skillを選ぶ経路へ切り替える。

Skills本文は製品に同梱された公開制作指針である。Jevを使う経路では、ユーザーのpromptとともにクラウドへ送信される。
Jevが無効なら呼び出さない。依頼をローカルモデルだけで処理するには、ローカルプロバイダを選び、Jevも無効にする。
この説明は、すべてのAgent／operationにJev送信を適用するものではない。別のJev routing／answer経路では、それぞれの設定と実装上の
context選択に従い、不要なproject contextを送らない。

## 共通面の現状と制限

共通operation catalog、共有Skills、内部Partnerからの共有API利用、production session／work branchの操作、MCP／bridgeからの
共通operation呼び出しが実装されている。従来のTauri IPC、MCP tool、floatctl commandなど、すべての操作が共通operationへ
移行したわけではない。接続のたびに`get_agent_tools`と`get_capabilities`を確認し、実装済みoperationだけを利用する。

現在の分析結果は、Float DAWのプロジェクト構造やレンダーされたデジタル信号に基づく。実際のスピーカーや部屋の音響、
すべての外部pluginの完全な再現性、音楽的な満足度を数値だけで保証するものではない。未知・未計測・fidelity warningは
判断材料と一緒に記録し、未確認を成功と表現しない。
