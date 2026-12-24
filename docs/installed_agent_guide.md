# インストール済みFloat DAWのヘッドレス操作

このガイドは`floatctl guide`から表示できる。インストール済みアプリとCLIで起動・編集でき、ソース、Rust、Node.js、Pythonは不要である。

## CLIの場所

macOSではアプリ内の`floatctl`を使う。別の場所へインストールした場合はパスを変更する。

```sh
CTL="/Applications/Float DAW.app/Contents/MacOS/floatctl"
"$CTL" guide
```

Windowsでは、インストール先の`float-desktop.exe`と同じフォルダにある`floatctl.exe`を使う。スタートメニューのショートカットの参照先からインストール先を確認できる。ユーザー単位のNSISインストールでは、登録された場所を取得する。

```powershell
$installation = Get-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Float DAW'
$ctl = Join-Path $installation.InstallLocation.Trim('"') 'floatctl.exe'
& $ctl guide
```

全ユーザー向けの場合は同じキーを`HKLM:`から読む。NSISの`both`モードはMultiUser初期化を使うため、`/D=...`だけで最終インストール先を決めない。ユーザー単位の既定は`$env:LOCALAPPDATA\Programs\Float DAW`である。

Linux で GTK を入れずに操作する場合は、[展開版（tar.gz）](linux_portable.md)の `floatctl launch` を使う。隣の `float-headless` が起動し、画面は不要。`--no-audio` を付ければ音声機器も不要になる。どちらの場合も ALSA や D-Bus の共有ライブラリは必要である。旧い展開版に `float-headless` がなければ従来の `float-desktop` が起動するため、GTK も必要になる。

Linux の `.deb`／`.rpm` では `floatctl` とランタイムは `/usr/bin` に、同梱音源やデモは `/usr/lib/Float DAW` に入る。deb は GUI のパッケージで、GTK 3 と WebKitGTK 4.1 に依存する。

```sh
CTL=/usr/bin/floatctl
"$CTL" guide
```

CLIは同じフォルダのruntimeを探す。CLIを別の場所へコピーした場合は`FLOAT_DESKTOP_BIN`でruntimeを指定する。PATHへの追加は任意である。

## 起動と操作の取得

例の`P`をプロジェクトの絶対パスへ置き換える。`--no-audio`は実デバイスの代わりに一定の速度で動作するバックエンドを使う。実デバイスを使う場合は省略する。GUIとヘッドレスは設定を共有し、設定を分ける場合は`FLOAT_CONFIG_DIR`を指定する。

```sh
"$CTL" launch --project P --new-project --no-audio --http-port 0
"$CTL" --project P describe
"$CTL" --project P get_command_schema '{"kind":"add_track"}'
"$CTL" --project P get_command_schema '{"kind":"insert_effect"}'
"$CTL" --project P get_command_schema '{"kind":"add_clip"}'
```

`launch`で起動した本体は、呼び出し元とは別のプロセスグループ（macOS・Linux）やジョブの外（Windows、ジョブが離脱を許す場合）で動き、コマンドが終わっても残る。使い終えたら`shutdown`で終了する。起動の完了前に`launch`を中断した場合も、本体が残ることがある。`--wait`を付けると本体は呼び出し元と同じグループに残り、Ctrl-Cで一緒に終了する。

エージェントのサンドボックスから使うときは、次の条件に注意する。

- ソケットを作れないサンドボックスでは、`launch`が`Operation not permitted`で止まる。Codex CLIの`workspace-write`（macOS）は、設定の`[sandbox_workspace_write]`で`network_access = true`にすると起動でき、Codexの終了後も本体が残る。
- Windowsで、離脱を許さないジョブの終了と一緒に子を止める環境では、本体も終了する。その環境の外で`launch`し、`--project P`を付けた操作だけを中から行う。

`describe`は操作名、引数、利用可能なCommand、schema versionを返す。`get_command_schema`はMIDIを含むCommandのJSON schemaを返す。既存のUUIDとrevisionは`state`から取得し、新しいトラック、クリップ、音源instanceには新しいUUIDを使う。

編集は`apply_batch`の`batch.commands`と`base_revision`で送る。Batchは一括で検証・反映し、`project.json`を直接書き換えない。共通制作APIの操作と権限は[共通制作Agentガイド](ai/shared_production_guide.md)を参照する。

PowerShellや長いJSONでは、UTF-8のJSON-linesをファイルへ保存し、`floatctl --project P script FILE`で実行する。各行は`{"method":"…","params":{…}}`とする。行ごとの要求は順に実行するため、全体を一括反映する編集は一つの`apply_batch`へまとめる。先頭BOMの有無はどちらも受け付ける。WindowsのパスはWindowsの形式で渡す。

## 外部プラグインの選択

```sh
"$CTL" --project P scan-plugins --seconds 120
```

CLIはキャッシュを使ってスキャンを繰り返し、既存workerの完了を待つ。大きなインストールでは複数回のスキャンが必要になる。スキャンが失敗しても個別に利用できる項目が含まれるため、各候補の状態と理由を確認する。個別RPCは`start_plugin_scan`、`get_plugin_scan_status`、`get_plugin_catalog`である。

MIDIトラックには利用可能な`instrument`、処理には`effect`を選ぶ。`insert_effect`にはcatalogの正確な`id`を渡す。Waves shell内の製品はVST3 class IDで区別する。MIDIクリップの拍位置は4分音符あたり960,000 ticks、または取得したschemaのtimebaseで指定する。一つのchainには一つのinstrumentを置く。

既存VST3プロジェクトを開く前に、その環境でclass IDのscan cacheを作る。音源を解決できないまま開いた場合は、スキャン後に保存せず終了し、再起動する。plugin healthとpreview fidelityを確認する。内蔵音源の代替出力が鳴ったことだけで、指定した外部音源のロードを判定しない。

## パラメータと音声

`get_plugin_editor_state`からパラメータIDと範囲を取得し、`set_plugin_editor_parameters`へ`instance_id`、`parameters`、`base_revision`を渡す。ネイティブエディタはGUIで使う。

サンプル音源は、起動していてもprogramが空なら音を出さない。ホストのパラメータで扱えないvendor presetは、状態を保存したプロジェクトから復元する。`.nki`と`.nksf`は汎用のplugin stateではない。プラグインのライセンス、ライブラリ、CPU architectureをインストール先と一致させる。対応形式はVST3、macOSのAU、CLAPである。CLAPは`.clap`をCLAP仕様の場所（macOSは`/Library/Audio/Plug-Ins/CLAP`と`~/Library/Audio/Plug-Ins/CLAP`、Windowsは`%COMMONPROGRAMFILES%\CLAP`と`%LOCALAPPDATA%\Programs\Common\CLAP`、Linuxは`~/.clap`と`/usr/lib/clap`）と、環境変数`CLAP_PATH`（Unixは`:`、Windowsは`;`区切り）のディレクトリから探す。検出した外部CLAPはカタログに`experimental`で表示するが、音声処理にはまだ対応しておらず（#128）、`available: false`でチェーンに挿入できない。VST2の`.vst`とCPU architectureをまたぐbridgeは対象外である。

```sh
"$CTL" --project P play
"$CTL" --project P capture /absolute/path/check.wav --seconds 2
"$CTL" --project P stop
"$CTL" --project P state
"$CTL" --project P save_project '{}'
```

peakとRMSが有限でゼロでないこと、dropped samples、xrunの増分、`tracks[].plugin_health`とunderrunの増分を確認する。`render_preview`と`export_audio`はファイルへレンダリングし、`analyze_project`は全体のラウドネス、スペクトル、クリッピング、ステレオ指標を返す。引数は`describe`で取得する。

プレビューの`fidelity`と書き出し進捗の`warnings`を確認する。書き出し要求はジョブを開始するため、終端の進捗イベントを待ってから出力音声を検査する。`export_audio`に`"wait": true`を付けると、この終端待ちをRPC呼び出し側で完結できる。応答はジョブの終端進捗イベント（`done`、`error`、成果物の`artifact`）で、`artifact.files[].blake3`と実際のファイルの照合、`artifact`の範囲・レートとWAVヘッダの照合まで1回の操作で検証できる。`timeout_ms`で待ち上限を指定できる。待ちを付けないまま`shutdown`すると書き出しは警告なく捨てられるため、一操作で終えるスクリプトでは`"wait": true`を使う。

## 保存と再起動

保存後は`has_unsaved_changes=false`、`plugin_state_capture_incomplete=false`と外部エフェクトの`state_ref`を確認する。`shutdown`は保存しない。終了とsession lockの解放を待ち、`launch --project P --no-audio`で再起動する。再起動時は`--new-project`を付けず、保存した状態と音声を再確認する。

Automationは認証付きのローカルアクセスであり、trusted UIの編集ポリシーを使う。`P/.floatdaw/automation.json`は起動ごとのtokenを含むため、レポート、Git、メッセージへコピーしない。外部MCPの権限は認証principalのgrantに従う。AIパートナーのRPCは、リクエストで指定したプロバイダまたはACPエージェントを使う。各サービスの認証は引き続き必要である。
