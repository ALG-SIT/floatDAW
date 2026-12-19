# Codex・Claude Agent・Antigravity・OpenCodeをPartnerで使う

Partner画面の「エージェント」で、内蔵Partner、Codex、Claude Agent、Antigravity、OpenCodeを切り替えられる。外部エージェントは自分のアカウントで認証する。課金と利用枠は各エージェントの契約・設定に従う。

## 接続

1. 事前のインストールは不要。FloatはまずPATHから`npx`を探す。macOSではHomebrewの標準配置とログインシェルの設定も使う。`npx`が見つからない場合は、初回接続時にnodejs.orgの公式Node.js（v24.22.2、SHA-256固定）を設定ディレクトリの`runtimes/`へ自動で取得し、以後はそれを使う。OpenCodeやAntigravityでは、ローカルの実行可能バイナリ（`opencode`、`agy_acp_server.par` / `agy_acp_server.exe`）が見つかった場合は優先して直接起動し、見つからない場合は固定バージョンのnpmパッケージ（`opencode-ai@1.19.3`、`@bamoo456/antigravity-acp@0.1.1`）をフォールバックとして使用する。
2. Partner画面でCodex、Claude Agent、Antigravity、またはOpenCodeを選ぶ。
3. 「接続」を押す。別の同意チェックやクラウド送信警告は表示しない。依頼は「送信」で実行し、エージェント自身のツール実行許可と、Undoで戻せないDAW操作の承認は別々に扱う。初回に管理版を起動する場合は、未取得の既定版を配布元から取得する。
4. ログインが必要な場合は、画面の認証方法を選ぶ。サブスクを使う場合、Codexは「ChatGPT」、Claudeは「Claude Subscription」を選ぶ。
5. ブラウザーの案内に従って認証する。端末へコードを入力する場合は、Partnerのログイン入力欄から送る。
6. 接続後は、同じ画面から曲について相談し、編集を依頼する。ログイン方法のボタンは閉じ、アカウントの状態を表示する。認証方法の変更と切断は右上のメニューから行う。
7. 送信欄のモデルピッカーで、接続先が公開するモデルを選ぶ。変更はエージェントの応答後に表示へ反映する。モデルの選択肢がないエージェントは既定モデルを使う。

作曲やMixには`create_midi_part`、`write_notes`、`set_track_mix`など、内蔵Partnerと共通の音楽操作を使える。同梱音源とドラムキットのロードにも対応する。

APIキーやプロバイダー設定がエージェント側で有効な場合は、その設定が課金先に影響する。Floatの内蔵Partnerに設定したキーは外部エージェントへ転送しない。

## 設定で使い方と更新を確認する

**設定 → AI Partner → 外部エージェント（ACP）** で、接続中のエージェントが報告した使用量を確認できる。セッションのコンテキスト（トークン数）と、アカウントの契約枠（使用率と次のリセット日時）は別の値である。日時は端末のタイムゾーンで表示する。接続していない相手には使用量の行を出さず、問い合わせもしない。

契約枠を公開するアダプターには、設定を開いたときと「契約枠を再取得」を押したときに、現在の接続で照会する。実行中の依頼を止めてまで照会はしない。Codex 2.2.2 は構造化した契約枠を公開しない。Claude Agent 0.93.0 は一部の枠の値を通知することがあるが、照会には対応しない。Codex 2.16.1 と Claude Agent 0.118.1 は契約枠の照会に対応する。ログイン方式によっては対応版でも値が報告されない。OpenCodeなどで契約枠が得られないときに、セッションのトークン数から割合やリセット日時を計算することはない。

「接続ツールの更新を確認」は、実行中・導入済み・Floatの既定版を区別し、Floatが許可した更新を表示する。「更新あり…」で対象とバージョンを確認し、「更新する」を押すと、Floatの管理フォルダーに新版を別途導入する。実行中の接続やログインはそのままで、次に接続するときから新版を使う。外部管理のCLIとその設定は書き換えない。外部CLIから版が報告されない場合、版番号は表示されない。

## 編集と停止

Partnerの対象ピッカーは表示しない。内蔵Partnerと外部エージェントは曲全体を参照し、具体的な対象は依頼文で伝える。内蔵PartnerはUndoで戻せない操作も承認なしで実行する（[ADR-0139](../adr/0139-partner-autonomy.md)）。外部エージェントの編集はFloatのMCPとCommandBusを通る。付与された権限でUndo可能な編集を直接反映し、Undoで戻せない操作はFloat側で承認する（[ADR-0132](../adr/0132-reversible-edits-need-no-approval.md)）。

作業の進捗は縦につながる一覧へ表示する。トラック名、音源、小節、ゲイン、実行後のトラック数や音符数を、その操作の入力とFloatが返した結果から表示する。各行を開くとrevisionと完了・失敗・実行中の状態を確認できる。会話を読み返している間は新しいイベントで末尾へ移動しない。

エージェント自身のファイル・シェル操作で許可を求められた場合は、内容を確認して選ぶ。これらの許可はDAWの編集承認とは別に扱う。

「停止」は、新しいDAW操作を拒否し、エージェントへ`session/cancel`を送る。接続と会話はそのまま続けられる。エージェントが5秒たっても応じない場合だけ、接続を切る。反映済みの編集は残る。必要に応じて履歴からUndoする。接続を切りたいときは、入力欄のモデル名のメニューから「切断」を選ぶ。接続が切れたときは、パネルの上に再接続の案内を出す。過去の会話を選ぶ操作は現在は画面に出していない。

内蔵Partnerと外部エージェントの会話は分かれている。切り替えても会話は混ざらず、外部接続はアプリを終了するまで保持する。対応する接続先では、再接続後も会話の一覧から以前の履歴を読み込める。

## 接続できない場合

- Node.jsの自動取得に失敗する: nodejs.orgへの接続を確認して再接続する。自動取得に対応しないOS・CPUでは、Node.jsをインストールしてFloatを起動し直す。
- アダプターの取得に失敗する: npm registryへの接続を確認して再接続する。
- ログイン後も失敗する: エージェント側の認証と課金設定を確認して再接続する。
- 接続が終了した: 「切断」を押してから接続し直す。接続先が履歴の読み込みに対応していれば、接続後に以前の会話を選ぶ。

## 自動操作

`floatctl`からも同じ`acp_request`を呼べる。接続IDは応答の`connection`を使う。イベントの取得は`poll`、認証方法は初期化応答の`authMethods`に従う。モデル変更は`set_model`に`config_id`と`value`を渡す。いずれもセッションの`configOptions`にあるモデルの値を使う。入力欄のモデル名から権限と推論の強さを選べる。`set_config` は広告された選択肢だけを受け付ける。`modes` のみなら `set_mode` に `value` を渡す。OpenCode の `connect` では `opencode_permission`（ask / edits / all）を省略すると既定のまま起動する。変更すると再接続する。

```bash
floatctl --project P acp_request '{"request":{"action":"connect","agent":"antigravity"}}'
floatctl --project P acp_request '{"request":{"action":"connect","agent":"opencode"}}'
floatctl --project P acp_request '{"request":{"action":"connect","agent":"codex"}}'
floatctl --project P acp_request '{"request":{"action":"poll","connection":"CONNECTION_ID"}}'
floatctl --project P acp_request '{"request":{"action":"prompt","connection":"CONNECTION_ID","text":"曲の状態を調べて"}}'
floatctl --project P acp_request '{"request":{"action":"disconnect","connection":"CONNECTION_ID"}}'
```

認証用の端末出力や接続情報を、共有するログやレポートへ保存しない。

## レンダーの引数

現在の曲全体をレンダーする`render_preview`には、サンプル単位の`range`だけを渡す。`draft_id`、`expected_revision`、`target`は省く。トラックやクリップの測定には`analyze_audio`を使う。下書きをレンダーする場合は`draft_id`と`expected_revision`の両方を渡し、その下書きの対象を`target`で指定する。

## 操作記録

内蔵PartnerとACPの制作操作は、設定フォルダーの`partner-traces`へローカルJSONLとして残る。ACPではモデル設定、依頼、実際のツール引数と結果、所要時間、revisionを確認できる。ログインコード、認証情報、PCMは記録しない。容量で打ち切った記録には`trace_truncated`が残る。

一回の編集は既定で4,096コマンドと4,096件の影響、依頼全体のUndoは別の予算で4,096件を上限にする。エージェントは`get_capabilities`から実際の上限を取得できる。65回目の小さな編集で一律に止まる扱いをやめ、個別の編集と依頼全体の履歴を別々に検査する。

実モデルの検証には`scripts/acp_production_accept.py`を使う。専用のプロジェクトを起動し、`--project`、`--out`、`--model`、工程ごとの`--prompt`を渡す。runnerは接続先が公開したモデルを選び、ツールイベントと工程前後の状態を記録する。許可要求を自動承認しない。

## 接続先の機能

送信欄で`/`を入力すると、接続先が公開したコマンドの候補と説明を表示する。上下キーで選び、TabまたはEnterで入力する。コマンドを選ぶと、対応する引数ヒントを表示する。接続先が公開する推論設定やモードも送信欄から選べる。これらの設定はFloatの編集承認を変更しない。

ループは検索結果のIDで読み込める。保存したプラグイン音色と、楽器・エフェクト・SENDバスを含むトラックプリセットも、共通APIで検索・保存・呼び出しができる。

## プラグイン画面を見ながら編集する

`open_plugin_editor`はバックエンドからエディターを開き、結果をツールへ返す。Partnerパネルのイベント受信を待たず、同じインスタンスの再呼び出しではウィンドウを再表示する。headlessでは`not_available`を返す。GUIの無人操作には`--non-interactive --automation`を使い、`--headless`を付けない。

応答の`kind: native`は`float-plugin-host`が表示するベンダー画面、`kind: generic`はFloatの汎用パラメーター画面を表す。`window_title`は製品名だけで重複しうる。対象は`instance_id`と`owner.process_id`で確認し、区別できなければ操作しない。`track_name`と`slot`で配置も確認できる。`owner`には実際のホストの`process_id`、`executable`、macOSの`app_path`を含む。computer useのアプリ選択では`owner.app_path`を使う。実行ファイルの略称`float-plugin-host`だけではアプリとして解決できない場合がある。

Floatは`get_plugin_editor_snapshot`と`plugin_editor_input`をACPのMCPツールとして提供する。Claudeを含め、Partner内でプラグイン画面を確認して操作できる。macOS 14.4以降ではScreenCaptureKitで子プロセス自身のウィンドウだけを取得し、画像をMCPのimageコンテンツとして返す。GPU描画にも対応し、別アプリの画面やデスクトップ全体は取得しない。入力は対象ウィンドウの内部に限定する。

操作は次の順で進める。

1. `inspect_track`から完全なインスタンスUUIDを取得し、`open_plugin_editor`へ渡す。
2. `get_plugin_editor_snapshot`へUUIDを渡し、画像を確認する。
3. `plugin_editor_input`へ`snapshot_id`、`expected_revision`、操作を渡す。座標は画像左上原点の0以上1未満の比率で指定する。クリック、ドラッグ、1024バイト以内の文字入力、列挙された移動キーを使える。画像は120秒以内の1回の操作に使い、操作後は画像を取得し直す。音色名、読み込み状態、エラーを確認する。
4. transportを停止し、状態を保存する。AU／VST3の単体音色は`save_plugin_preset`、チェーン全体は`save_track_preset`で保存する。`list_plugin_presets`のIDで同じバックエンド・プラグインへ読み込む。現在のrevisionを取得してから次の編集を始める。
5. 保存した状態を復元し、新しいレンダーで発音と有限値を確認する。数値による発音確認を、試聴したとの報告に置き換えない。

Linux、headless、汎用エディターでは、保存済みpresetやライブmetadataによるパラメーター編集を使う。画面操作が必要な工程と、実行できた工程を分けて返す。具体的な判断手順は`read_production_skill`の`sound-selection`にも含む。

## Claudeのcomputer useを使う環境

Claude Codeには、macOSの対話セッション向けに組み込みMCPサーバー`computer-use`がある。対話セッションの`/mcp`から有効にし、macOSのAccessibilityとScreen Recording、対象アプリへのアクセスを許可して使う。Claude Desktopにもcomputer useがある。利用条件と有効化手順は[Claude Codeの公式ガイド](https://code.claude.com/docs/en/computer-use)と[Desktopの公式ガイド](https://code.claude.com/docs/en/desktop#let-claude-use-your-computer)に従う。

公式ガイドでは、CLIの組み込みcomputer useは非対話の`-p`モードに対応しない。FloatのClaude ACP接続はAgent SDKから別のセッションを作るため、Desktopや別の対話CLIで使えるツールを、そのまま使えるとは扱わない。接続先の実際のツールで画面取得・入力を確認する。「Claudeにはcomputer useがない」と一般化しない。

組み込みcomputer useでFloatを操作する場合は、対話Claude CodeまたはClaude Desktopで作業し、Floatの`floatctl`とGUIを併用する。`floatctl --project P agent_call '{"method":"open_plugin_editor","params":{"instance_id":"INSTANCE_UUID"}}'`の結果から`owner.app_path`と`owner.process_id`を取得し、computer useでそのホストを選ぶ。タイトルだけでは対象を決めない。譜面、パラメーター、保存、レンダーは共通APIを使い、ベンダー画面でしかできない設定をcomputer useで行う。

FloatのACPセッションには、上記のプラグイン専用ツールを渡す。低レベルのClaude APIでcomputer-use toolを宣言する場合も、スクリーンショット取得と入力を実行するdriverはアプリケーション側で用意する。[公式のtool実装ガイド](https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool)に従い、組み込み機能を有効にしただけでSDKへ転送されるとは説明しない。

画像と入力は`ExecuteSafe`権限を必要とし、session、revision、画面サイズが変わった画像を拒否する。画像データは制作トレースへ保存しない。入力後の確認に失敗した場合は`input_dispatched`を確認し、連続再試行を避ける。画面操作で変化したパラメーターは既存のネイティブ編集監視からCommandBusへ反映する。音色の永続化は停止後の`save_plugin_preset`で行う。

## OSごとの対応

共通APIの引数、画像形式、権限、revision検査はOSに依存しない。`open_plugin_editor`の`computer_use.available`と`reason`で専用画面操作の利用可否を確認する。macOS 14.4以降ではScreenCaptureKit、Windows 10 version 1903以降／11ではWindows Graphics CaptureでGPU描画を取得する。どちらもプラグインホスト自身のウィンドウを対象にする。WindowsではD3D11のフレームからクライアント領域を切り出し、DPIの異なる環境でも画像左上原点の座標を使う。入力は所有する子ウィンドウへ送り、システム全体の入力注入は使わない。

AUはmacOS専用で、AUの`.floatsound`をWindowsのVST3へ読み込むことはできない。WindowsではVST3の音色保存を使う。OS固有の取得・入力は`float-plugin-sandbox`のnative adapterへ閉じ込め、PartnerとMCPは共通の操作契約を使う。Linuxとheadlessにはネイティブ画面操作を提供しない。Windowsの描画・入力の実機検証はWindows環境で行う。
