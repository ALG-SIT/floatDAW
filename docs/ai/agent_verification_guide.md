# エージェントのローカル動作確認

実プロジェクト・個人設定を使わず、生成物は ignored の `tmp/` または OS の一時領域へ置く。
認証用 discovery の token を報告書・コミットへ転記しない。製品ビルドに `e2e` を有効化しない。

内部Partner・GUI・MCP・headlessで共通の制作SkillsとAgent API、権限、production session、
変更を一部ずつ採用できるwork branchについては
[共通制作Agentガイド](shared_production_guide.md)を参照する。共有API経由の新しい操作面を説明する文書であり、
既存の全Tauri/MCPコマンドがすでに統合済みという意味ではない。

## 準備

```powershell
# リポジトリルート
cargo build -p float-desktop -p float-runtime -p float-tools -p float-plugin-sandbox -p float-plugin --bins
cd apps/desktop
bun install --frozen-lockfile
bun run build
cd ../..
```

WindowsではMSVC Build ToolsとWebView2が必要。別worktreeの実行ファイルやサーバーを使用しない。
Windowsでは起動中のexeを再ビルドできないため、Rustのビルド／テスト前に検証用アプリを終了する。
`float-plugin-host`と`float-vst3-scanner`も同じビルドから用意する。そうしないと外部プラグインが
別ビルドの補助バイナリで動作するか、機能縮退する。

## インストール済み配布物からの操作（ソース不要）

同梱の `floatctl guide` を最初に実行する。[同梱ガイド](../installed_agent_guide.md)は
ソースcheckoutを必要としない操作手順で、`describe`／`get_command_schema`による
実際のCommandスキーマ取得とプラグインを使うMIDI制作を含む。

`bun run bundle`で作ったインストーラーを導入したマシンでは、ソースcheckout・cargo・npmなしで
CodexやClaude Codeからheadless操作できる。同梱の`floatctl`を使う。以降の`state`／`capture`／
`record-*`／`shutdown`などの使い方はソースcheckout時と同じ。

```bash
# macOS（例: .dmg から /Applications へ配置した場合。バンドル内配置は実 .app で確認済み）
"/Applications/Float DAW.app/Contents/MacOS/floatctl" launch --project P --new-project --no-audio --http-port 0
```

Windows ではインストール先の `floatctl.exe` を使う。実行ファイル名は実証済み
（cargo bin名のまま。MSI File tableに `float-desktop.exe` / `floatctl.exe` /
`float-plugin-host.exe` / `float-vst3-scanner.exe` が入ることを2026-10-02に確認）。
インストール先ディレクトリは初回インストール検証で確定してから本書へ追記する。
それまではスタートメニューのショートカットから実パスを特定するか、
`$FLOAT_DESKTOP_BIN` に `float-desktop.exe` の絶対パスを渡して確定させる。

- `floatctl launch` は各ディレクトリで `float-headless` → `float-desktop` の順に探す。探索順は
  `$FLOAT_DESKTOP_BIN` → floatctl と同ディレクトリ → enclosing `.app` の `Contents/MacOS`
  → Windows の Program Files / LocalAppData 配下（存在するものだけ）
  → PATH。隣に `float-desktop` しかなければ別の版の `float-headless` より優先する。
  `$FLOAT_DESKTOP_BIN` は指定したものだけを使う。PATH では `float-headless` の起動が
  `NotFound` のときだけ `float-desktop` を試す。起動後に失敗しても切り替えない。
  開発ツリーでは `target/debug/float-headless` が先に選ばれる。`-p float-desktop` だけのビルドは
  これを更新しないので、`-p float-runtime` も一緒にビルドする（古い `float-headless` が残っていると、
  直したコードではなくそちらが起動する）。
- GUI シェルを経由せず headless ランタイムだけ使う場合も、プラグイン sidecar の解決は
  実行ファイル隣接が優先される。配布物のVST3能力は、同梱scannerの
  `--capabilities` が返す `vst3_sdk_bridge` で確認する。macOSでは
  `"/Applications/Float DAW.app/Contents/MacOS/float-vst3-scanner" --capabilities`、
  Windowsではインストール先で `.\float-vst3-scanner.exe --capabilities` を実行する。
  `src-tauri/binaries/sidecars.manifest.json` はビルド時の監査記録で、配布物には同梱しない。
  `false` の配布物ではスキャナ／ホストが stub であり、全 VST3 が unloadable 扱いになる。
  なお配布ビルドは既定でSDKブリッジ必須になり、`FLOAT_ALLOW_STUB_VST3=1` なしのstub同梱は
  梱包時に失敗する。
- Windows NSISのper-user受け入れでは、HKCUのuninstall登録値が示す
  `%LOCALAPPDATA%\Programs\Float DAW` の4exeから制作・保存・再起動を確認した。
  実際の配置先は[同梱ガイド](../installed_agent_guide.md)の手順で登録値から取得する。

## バックエンドと音声

GUI 依存のない入口を単独で検証する場合は、`cargo build --locked -p float-runtime --bin float-headless` の後、
`target/debug/float-headless --project P --new-project --no-audio --automation-http-port 0` を直接起動する。
標準出力の最初の行には接続用の認証情報が含まれる。ログには残さず、別の端末から `floatctl --project P state` で確認し、
`floatctl --project P shutdown` で終了する。既存のプロジェクトを開くときは `--new-project` を外す。
起動した実体は発見情報の PID から Linux では `readlink /proc/<PID>/exe`、macOS では
`ps -o comm= -p <PID>`、Windows では `(Get-Process -Id <PID>).Path` で確認する。
`float-headless` でも診断の接頭辞は `float-desktop:` なので、接頭辞では判別できない。

Linux 配布と同じ Ubuntu 24.04 でビルドした 2 本を、Docker で検証する。出力には新しいディレクトリを使う。

```sh
scripts/verify-linux-headless.sh target/debug tmp/no-gtk
# 対象を絞る場合は末尾に debian:13-slim または ubuntu:26.04 を指定する。
```

既定では両イメージで GUI ライブラリの不在とリンク先を確認し、ネットワークを切って MIDI 編集、保存、
再起動、WAV 書き出しを実行する。イメージごとに `cache.txt`、`ldd.txt`、`sha256.txt`、`report.json` が残る。
GTK があるホストで旧入口を確認する場合は `floatctl` と `float-desktop` だけを同じディレクトリにコピーし、
`python3 scripts/verify_installed_headless.py --install-root DIR --output OUT --headless-smoke --expect-runtime float-desktop`
を実行する。`--expect-runtime` は選択を強制せず、初回と再起動時の実体を照合する。

出荷する tar.gz の検証は `--portable` を付けて展開先のディレクトリ全体を渡す（`docs/linux_portable.md`）。
macOS の Docker Desktop で外付け APFS を bind mount すると、同梱するファイルの読み取り権限が失われ、
deb の作成が `Permission denied` で止まることがある。そのときは `CARGO_TARGET_DIR` だけでなく、
`git archive HEAD` で取り出したソースも Docker の名前付き volume に置き、そこで
`bun install --frozen-lockfile` と `bun run bundle --bundles deb` を実行する。

`FLOAT_CONFIG_DIR` を検証専用ディレクトリへ設定する。PowerShell では、例えば
`$env:FLOAT_CONFIG_DIR = "$PWD\tmp\agent-check\config"` と指定する。

```powershell
target/debug/floatctl.exe launch --project tmp/agent-check/project --new-project --no-audio --http-port 0
target/debug/floatctl.exe --project tmp/agent-check/project add-track "Acceptance track"
target/debug/floatctl.exe --project tmp/agent-check/project state
target/debug/floatctl.exe --project tmp/agent-check/project describe
```

Windows の RPC は認証付き loopback HTTP、Unix は Unix socket を使用する。discovery は
`P/.floatdaw/automation.json`。Tauri コマンドと同名のメソッドを JSON params で呼び出せる。
PowerShell のネイティブ引数 quoting を避ける場合、JSON-lines の
`{"method":"…","params":{…}}` をファイルへ書き、`floatctl --project P script FILE` を使う。
メソッドとパラメータは `describe` と `crates/float-runtime/src/automation.rs` を正とする。

Unix ではソケットの `bind` が権限エラー（`EPERM` / `EACCES`）のときだけ、本体が `127.0.0.1` の HTTP だけで待ち受ける。`floatctl` は `automation.json` を見て接続先を選ぶので、使い方は変わらない。`automation.json` の `socket_path` が空で `http_url` があれば HTTP のみ。両方あれば Unix ソケットを使う。モード `0600` のソケットと異なり、HTTP には同じマシンの他ユーザーも接続できるが、起動ごとのトークンがなければ操作もイベント購読もできない。常駐 MCP ブリッジのソケットも権限で拒否された場合、ヘッドレス起動は常駐ブリッジなしで続行する。`floatctl` からの操作は影響を受けない。

`play` → `capture out.wav --seconds 1` → `stop` で、RT コールバックのマスター出力を保存する。
`float-audio-lab analyze --wav out.wav --kind full --report-json analysis.json` で数値化する。
`--no-audio` は実時間ペースの NullBackend。実デバイス確認ではこのフラグを外し、
`runtime_metrics` のデバイス条件、xrun の試験前後差分も記録する。

標準受け入れは、ビルド後に `scripts/agent_accept.sh --work tmp/agent-check/accept --keep`。
このスクリプトは `capture_status` のサンプル数の増分を使い、ステレオで 40,000 フレームがたまるまで最大 10 秒待つ。
保存した WAV とキャプチャ結果から、フレーム数、ピーク、ドロップ、非有限値、不連続を確認する。
`floatctl capture --seconds` は従来どおり、指定した実時間だけキャプチャを続ける。
Windows では Git Bash から実行する（PowerShell からは Git の bash.exe を指定できる）。
ゴールデン回帰は `cargo test -p float-engine --test engine_integration golden_render_0082::`。

### リモートUIの引数と破壊的操作の承認

Automation RPCの`duplicate_tracks`は`track_ids`と`base_revision`を必須とする。
Command schema v16で追加した`include_clips`を省略するか`false`にすると設定だけを複製する。`true`にすると反復素材を含むリージョンも独立したIDで複製し、選択全体を1回でUndoできる。

タイムラインで反復素材の左端を短くし、Option（Alt）ドラッグと切り取り後の貼り付けで、先頭の音と非表示のノートが元と一致することを確認する。コピー時の履歴が失われた場合は、別の内容を貼り付けずに`StaleDraft`を返す。
`trackIds`、`baseRevision`、`includeClips`も受け付ける。両表記を渡す場合は、JSON値が同一のときだけ
受け付け、異なる値は拒否する。revisionは`u64`の整数として検査し、文字列、浮動小数点数、
負数、範囲外の値を変換しない。ネイティブTauriの呼び出しは従来どおりcamelCaseを使う。

```sh
floatctl --project P duplicate_tracks '{"track_ids":["<track UUID>"],"base_revision":1,"include_clips":true}'
```

トラック・クリップの削除やプラグインの差し替えは、Undoで戻せる通常の編集である（[ADR-0132](../adr/0132-reversible-edits-need-no-approval.md)）。
`floatctl`では`apply_batch`を使い、対象revisionが分かる場合は`base_revision`で指定する。

```sh
floatctl --project P apply_batch '{"batch":{"label":"Delete track","commands":[{"kind":"delete_track","payload":{"track":"<track UUID>"}}]},"base_revision":1}'
```

将来のUndoで戻せない操作向けに`confirm_destructive`を残す。ブラウザーのリモートアダプターは、バッチとrevisionを確認前に保存する。
確認ダイアログにはバッチ名、全コマンドのJSON、対象revisionを表示する。取消、確認APIの欠如、
確認APIの例外では`null`を返し、ネットワークへ送信しない。承認した場合だけ、保存した元の内容へ
`approve:true`を付けて送信する。呼び出し側が`approve:true`を渡しても、このブラウザー確認を省略しない。
ブラウザー側のrevisionはJavaScriptで正確に表せる非負の整数に限る。
`duplicate_tracks`と`confirm_destructive`では呼び出し元のrevisionを必須とし、欠落時に現在値を補わない。

履歴パネルでは「現在」の上に、やり直せる操作が表示されます。行を選ぶと、そこまで順にやり直します。新しく編集すると残りの行は消えます。
`query_state` の `redo_history` は同じセッションの未適用履歴を次にやり直す順で返します。従来の `history` は適用済みの新しい順のままです。
リモートのUndo／Redoは、まず状態からrevisionを取得し、`base_revision`と`approve:false`で実行する。
現在のコマンドでは通常のUndo／Redoに承認は不要。古いrevisionのエラーを再取得や再試行で回避しない。
呼び出し側が`base_revision`を渡した場合はその値を使う。
RPCのUndo／Redoは`base_revision`を省略した既存クライアントも受け付ける。

ヘッドレスRPCはダイアログを出さない。`confirm_destructive`には真偽値の`approve`を必須とし、
`false`なら適用せず`null`を返す。Undo／Redoでは`approve`を省略できる。
真偽値以外の`approve`は拒否する。実ブラウザーの受け入れでは、Playwrightの`page`に明示的な
`dialog`ハンドラーを登録し、表示したバッチとrevision、取消時の送信ゼロ、承認時の送信内容を検査する。

## ローカルループの検索と利用

設定したLoopフォルダのWAVをローカルで解析し、`sound-library/loop-index.json`へ増分保存する。サイズと更新時刻が変わらず、現在のモデル空間に合うベクトルがある音源は再処理しない。新規音源や変更音源は4件ずつ読み込み、Gemmaへの推論は2件ずつ行う。GemmaモデルのID・revision・前処理が変わるとベクトルを作り直す。音声解析は最大60秒または16 Miサンプルを対象にし、結果に`truncated`と`analyzed_seconds`を含める。Gemmaが使えない場合はファイル名とタグで検索し、音声の意味による一致として報告しない。

```powershell
target/debug/floatctl.exe --project P refresh_loop_library_index '{}'
target/debug/floatctl.exe --project P get_loop_library_index_status '{}'
target/debug/floatctl.exe --project P search_loop_library '{"query":"warm dusty vinyl drum break","limit":10}'
target/debug/floatctl.exe --project P inspect_loop_library_item '{"id":"loop:<id>"}'
# 検索結果のpathを使い、通常のimport_media_new_trackへ接続する。
target/debug/floatctl.exe --project P import_media_new_track '{"path":"<result path>","start_sample":0,"job_id":"loop-search-import-1"}'
target/debug/floatctl.exe --project P get_import_status '{"job_id":"loop-search-import-1"}'
target/debug/floatctl.exe --project P state
```

`search_loop_library`は保存済みindexから候補を検索し、バックグラウンド更新中は`index.indexing=true`を返す。`refresh_loop_library_index`は更新をキューへ入れ、直ちに現在の件数を返す。結果は設定済みfolderの実体パスに属する音源だけに絞る。AI Partnerは検索結果の`path`と`analysis.description`を確認して選択し、revisionを検査する通常のimport toolでプロジェクトへ追加する。

更新中は`get_loop_library_index_status`で件数と`indexing`、`retry_pending`、失敗理由を確認する。この読み取りは索引更新もテキスト推論も起動しない。更新と再試行待ちが終わったら、同じ検索語で候補を取得する。

## 外部プラグイン（VST3）

SDK の取得とリファレンスプラグインのビルドは `docs/windows_build.md` を参照。
カタログはスキャンしてから class id（`vst3:<32桁hex>`）で挿入する。

```powershell
target/debug/floatctl.exe --project P start_plugin_scan '{}'
target/debug/floatctl.exe --project P get_plugin_scan_status '{}'   # phase が ready / timed_out になるまで
target/debug/floatctl.exe --project P get_plugin_catalog '{}'
# apply_batch: add_track → insert_effect {"plugin_id":"vst3:<CLASSID>"} → add_clip
target/debug/floatctl.exe --project P state              # tracks[].plugin_health の status / underruns
target/debug/floatctl.exe --project P events --seconds 30 # 書き出し進捗やヘルス変化（Windows は SSE）
```

`plugin_health[].underruns` は測定区間の前後差で評価し、`capture` の dropped/xrun とは区別する。

`export_audio` はジョブ開始のみを応答する。終端を1回のRPCで待つには `"wait": true` を付け、
必要に応じて `timeout_ms` を指定する。応答は終端進捗イベント（`done`、`error`、`artifact`）で、
`artifact.files[].blake3` と実ファイル、`artifact` の範囲・レートとWAVヘッダを照合する。
待たずに `shutdown` した場合、進行中の書き出しは警告なく捨てられる。

トラックのsoloなどの編集で `audio graph activation is busy` が返った場合は、処理中のcallback／helperが完了してから再試行する。
このとき変更は反映されていない。文面ではなく `error.tool_error.code` が `busy` であることで判定し、約100 ms待って同じ要求を送る。
3回続けて `busy` が返ったら同じ間隔で繰り返さず、再生を止めてから送り直す。それでも `busy` が続く場合は応答していないプラグインがあるので、`reinstantiate_plugins` で対象を作り直す。
MCPとAIパートナーのツールも同じ `busy` を返す。`details.reason` が `plugin_recovery_required` のときは待っても解消しないので、次の手順を使う。
`audio graph activation requires plug-in recovery` は別の状態であり、待機だけで解消するとは限らない。
起動中にhelperが入力区間を取りこぼすと、healthが `available` でも最終レシートに `InputGap` が残り、安全なgraph切替を拒否する。
停止中に `floatctl --project P save_project '{}'` を実行すると、既存のstate capture経路がガード下でInputGapを再armする。
`state` の `plugin_state_capture_incomplete`／`plugin_state_capture_deferred` がともにfalseであることを確認し、元の編集を再試行する。
回復できない場合はプロジェクトを開き直す。停止中の外部state captureを伴うautosave（120秒間隔）でも回復する場合があるが、
固定時間待ちをロード完了の判定として使わない。再生中のSaveは外部state captureを延期するため、この回復手順の代用にはならない。
この手順はベンダーのサンプルロード完了や発音を保証しないので、音源ごとのMIDI区間をcaptureして別に確認する。
`details.reason` が `clap_restore_unavailable` のときは、再生を止めてから同じ操作をやり直す。更新されたプラグインは、操作が成功しても利用不可になる場合がある。

素材の取り込みはジョブ内でコミットする。起動要求が成功しても、ジョブは後から `failed` になり得る。アクティベーション拒否の場合、`float://import-progress` の `failed` イベントと `get_import_status` の結果に同じ `tool_error` が入る。ACP の後処理は待機したジョブの結果にこの項目を残し、デスクトップの待機処理も拒否時のエラーにこの項目を残す。既存の `error` は表示用の文字列として残る。分類は `tool_error.code` と `tool_error.details.reason` を読み、`tool_error.hint` の案内に従う。`commit_applied` は `false` で、新しいメディアやクリップは登録されていない。成功・取消・一般の失敗、および旧版の応答には `tool_error` がない。

保存後は `project.json` の各 chain の `state_ref` が null でないこと、`query_state` の
`plugin_state_capture_incomplete` が false であることを確認する（ベンダー state の保存漏れ検出）。
Windows の live preset 検証ではエディタを開いたまま vendor browser からプリセットを選び、
継続アニメーション中にも保存し、終了・再起動後のプリセット名と RT capture を確認する。
`FLOAT_SANDBOX_DIAGNOSTICS=1` は非RT側の `editor_events` に時刻、種類別件数、
active/pending/uncertain、restart flags を記録する。ユーザー Begin が残る間は保存を保留し、
vendor-only 通知は blob capture を妨げない（[ADR-0095 追補](../adr/0095-plugin-state-capture-and-undo.md)）。
オフライン preview の sample readiness は別に測り、無音の初回結果を RT 成功で置き換えない。
初回・状態変更後の外部個体は非RT workerで5秒間の無音処理を実時間で行う
（[ADR-0098](../adr/0098-offline-foreign-plugin-preparation.md)）。同じオフライン個体の
再レンダーはこの待機を繰り返さない。共通のロード完了APIがないため、previewの
`fidelity.warnings` と書き出しの `ExportProgress.readiness_notes` に
`plugin_load_readiness_unverified` が残る。この情報は5秒を超える音色・サンプルロードの
完了を保証せず、実際のバイパスや無音を検出した意味でもない。書き出しの
`ExportProgress.warnings` と `degraded` は、バイパスなど出力の劣化を示す警告に使う。
利用不可のプラグイン、起動・状態読み込み失敗、描画中の処理失敗は、引き続き書き出しを
失敗として扱う。
実測では別ランタイムへ開き直し、最初のpreviewと最初のexportをそれぞれ測る。
Windows で `floatctl launch` の出力をパイプしても、ランタイムは呼び出し元の stdout/stderr を
保持しない（stderr は `%TEMP%\floatctl-runtime-*.log`）。Git Bash から RPC へパスを渡す場合は
`cygpath -w` で Windows 形式にする（`/c/...` はランタイムで `C:\c\...` と解釈される）。
ネイティブエディタは GUI 起動時のみ `open_plugin_editor` で開け、子プロセスの HWND として現れる。
Windows の DPI 検証では、その実行時の `GetDpiForWindow` / ウィンドウの awareness と
物理 client サイズを記録する。対応ビューは PMv2 と content scale、非対応・拒否ビューは
unaware 窓を Windows が拡大する（[ADR-0097](../adr/0097-windows-vst3-editor-dpi.md)）。
`getSize` / `onSize` は窓内の座標系、Windows sandbox の open/status/resize は物理 px。
撮影側も DPI-aware にして `GetWindowRect` と画面コピーを行い、窓だけが大きくなって
描画が一部に残っていないこと、文字サイズ、再オープン後の表示を画像で確認する。

コンポーネントとコントローラの接続はUIスレッドへ固定したプロキシを通す。
UIスレッドの `notify` は同期転送し、それ以外はSDK参照ホストと同じく `kResultFalse` で拒否する
（[ADR-0033追補](../adr/0033-vst3-formal-teardown-sequencing.md)）。GUIを開かずにこの契約と
実プラグインの処理・state復元を検証できる。

```powershell
# SDK環境とFLOAT_PLUGIN_HOSTを自分のworktreeのビルドへ設定して実行。
cargo test -p float-vst3 connection_proxy -- --test-threads=1
# 実機のバンドルパスをFLOAT_VST3_REAL_{YAMAHA,OZONE,KONTAKT,MASSIVE}_BUNDLEへ設定。
cargo test -p float-plugin-sandbox --test vst3_connection_compatibility -- --test-threads=1 --nocapture
```

実プラグインテストは未設定のバンドルをskipする。処理済みのブロックだけでpeak/rmsを集計し、
同一インスタンスへの復元と子プロセス再作成後の復元を確認する。終了ログの `graceful=false` は
既存の500ms期限を超えて強制終了した意味で、正常teardown成功とは扱わない。

## headless の楽器・終了検証

スキャン後も `apply_batch` の外部楽器二重挿入は `MultipleInstruments` でBatch全体が拒否される。
エフェクトの追加は許可される。Serviceがsandbox READYとスキャン済みVST3情報から役割を解決し、Coreが検証する。
楽器のあるチェーンで外部役割が未解決なら `PluginRoleUnresolved` で拒否する。
既存の二重楽器チェーンは読み込め、`query_state.load_notice` を確認して修復する。
`get_plugin_editor_state` の `name` は確認済みカタログ製品名、未解決時はbundle stem／backend名。

`floatctl --project P shutdown` は保存せず終了し、JSONで
`shutting_down`, `unsaved_changes_discarded`, `recovery_location_kind`, `autosave_available` を返す。
`recovery_location_kind="project_autosave"` はP内の `autosave/` を示す。パスは返さない。
autosaveの存在は全変更の回復保証ではなく、終了時の最終autosaveも作らない。
通常終了後の起動は自動回復を保証しない。変更を残す検証は終了前に `save_project` と
`query_state.has_unsaved_changes=false` を確認する。破棄フラグは終了要求時点の状態である。

## UI

起動したバックエンドと同じ project を指定する。mock を付けずに実状態を検査する。

```powershell
# apps/desktop から実行。worktree ごとに空きポートを指定
bun run floatui --project ../../tmp/agent-check/project --port 1437 open
bun run floatui --project ../../tmp/agent-check/project click add-track
bun run floatui --project ../../tmp/agent-check/project click add-track-audio-choice
bun run floatui --project ../../tmp/agent-check/project snapshot
bun run floatui --project ../../tmp/agent-check/project screenshot ../../tmp/agent-check/ui.png
bun run floatui --project ../../tmp/agent-check/project console
bun run floatui --project ../../tmp/agent-check/project close
```

snapshot の revision、track/clip ID、transport と `floatctl state` を突き合わせる。
これは Chromium の実 React UI。Windows ネイティブ WebView2 の確認とは区別する。
macOS では、ヘッドレスの `floatui` と Playwright の UI テストがフル Chromium（`channel: "chromium"`）を使う。
Chromium Headless Shell では操作が途中で止まることがあるため。`bun run playwright install chromium` で両方が入る。`--only-shell` で入れた環境では、フル Chromium がないと起動時に失敗するので、入れ直す。
Linux と CI は従来どおり Headless Shell を使う。
ネイティブ起動も `--project P --non-interactive --automation --automation-http-port 0` を指定し、
回復ダイアログへの人間の応答に依存しない。

終了時は `floatctl --project P shutdown`。検証用 discovery の撤去、app、floatui、Vite の
残留を確認する。他人のプロセスを停止しない。報告にはコマンド、条件、数値、画像パス、
未実行範囲を記載する。録音のファイル入力／MIDI 注入は実機入力の合格と区別する。

### オーディオの重ね録り

`cargo test -p float-desktop --test recording_injection audio_overdub_plays_backing_and_commits_the_live_waveform` は、
ペース付きWAV入力とNullBackendで、録音中の伴奏をマスター出力タップから、停止後の重なりを同一区間のレンダーから検査する。
実機では別トラックに伴奏を置き、入力を選んで録音する。カウントインなしでも再生位置が進み、
`query_state.recording` の `preview_start_sample` から `preview_frames` 分だけ波形が伸びることを確認する。
`preview_peaks` は `preview_bin_frames` ごとの全入力チャンネルの絶対ピークで、最後の区間は途中までの場合がある。
停止ボタン、Space、再度の録音ボタンは `stop_recording` で確定する。先頭に戻り、伴奏とテイクを一緒に再生する。

### バックエンドなしのレイアウト確認

Tauri IPC をモックした 8 トラック fixture で主要画面（mixer／device／piano roll／各 context タブ／
tempo map／settings／export／plugin editor）を 1920x1200 と 1280x800 で撮影する。レイアウト崩れの
目視確認用で、エンジン状態の検証には使わない（上記の実バックエンド手順を使う）。

```bash
cd apps/desktop
PLAYWRIGHT_BROWSERS_PATH=/opt/pw-browsers node scripts/ui-screens.mjs --out /tmp/ui-screens
# 任意: --port 1433 --sizes 1280x800 --only 02-mixer,03-device-chain
```

## インストール済み成果物の受け入れ

```sh
python3 scripts/verify_installed_headless.py --install-root '/Applications/Float DAW.app' --output tmp/installed-acceptance
# Windows: python scripts/verify_installed_headless.py --install-root 'C:\actual-install-dir' --output tmp/installed-acceptance
# Linux (.deb/.rpm): python3 scripts/verify_installed_headless.py --install-root /usr/bin --expect-runtime float-headless --output tmp/installed-acceptance
```

この検証スクリプトはPythonを使う。headless操作とEmbeddingGemma 2による音色検索には、Pythonは不要である。
インストール済みのバイナリ（Linuxは`float-headless`を含む6本、macOSとWindowsは5本）のみを使い、異なるcwdでSDK能力、ガイド／スキーマ、
MIDI作成、preview、Undo／Redo、RT capture、save/restart、WAV・FLAC・MP3・M4Aの書き出しと読み戻し、
同梱デモの読み込みと再生を検証する。Linuxで`--expect-runtime float-headless`を付けると、`float-headless`の欠落と、起動した実行ファイルの食い違いを失敗にする（付けないと、`float-headless`のない旧い配布物として`float-desktop`で通る）。Linuxでは`/usr/bin`の隣の`lib/Float DAW`をリソースとして読む。`--plugin-id`で実音源も指定できる。
保存するレポートにdiscovery tokenを含めない。Windows Release workflowはNSISの
実インストール後に同じ検証を実行する。

## 外部楽器の互換性と音色ライブラリ

インストール済みのAU／VST3楽器を検証するときは、同じビルドの`floatctl`、
`float-desktop`、`float-plugin-host`、`float-vst3-scanner`を専用フォルダーにコピーして使う。
Cargoのテストがビルド先のhelperを置き換えても、測定条件が変わらないようにする。

```sh
python3 scripts/verify_plugin_instrument_matrix.py --bin-dir /tmp/float-audit-bin --output /tmp/float-plugin-matrix
```

各ケースは新しいプロジェクトでMIDIを鳴らし、offline preview、マスター出力capture、
状態の保存、runtimeの終了と再起動を確認する。音が出ること、health、xrun／underrunを
別々に記録する。空のサンプラーや認証前の音源が無音でも、発音成功として数えない。
`augn`のファイル再生・受信・音声合成には、それぞれの入力条件が必要である。
製品のネイティブUIは`float-plugin-sandbox`の`plugin_editor_probe` exampleで別に確認する。

音色の自動登録と検索には、[EmbeddingGemma 2のローカル設定](../embeddinggemma2-local-setup.md)を用意し、次を実行する。

```sh
python3 scripts/verify_sound_library.py --bin-dir /tmp/float-audit-bin --output /tmp/float-sound-acceptance --seed-config /tmp/float-plugin-matrix/catalog-scan/config --embedding-config '/path/to/sound-library/embedding-runtime.json'
```

この検証は初回保存からの状態・試聴音・分析・768次元ベクトルの作成、数値範囲での絞り込み、
revision検査、別インスタンスへのheadless読み込みと発音を確認する。
`--plugin-id`で対象を変え、UIだけで音源を読み込める製品は画面操作と状態取得も別に確認する。
モデルがない場合はメタデータ検索へ切り替わるため、semantic検索の受け入れとは分ける。
音色ライブラリの構成とAgent operationは[ADR-0112](../adr/0112-captured-plugin-sound-search.md)に示す。

## ループ検索の実モデル受け入れ

```sh
python3 scripts/verify_loop_search.py --bin-dir target/debug --embedding-config '/path/to/sound-library/embedding-runtime.json' --output tmp/loop-acceptance
```

この検証は生成したWAVと独立した設定を使い、音声ベクトル、数値解析、共通Agent APIでの検索、素材の取り込み、Undoを確認する。検索順位の一般的な精度は、この少数の素材だけでは評価しない。構成は[ADR-0113](../adr/0113-loop-library-search-and-docked-workspace.md)に示す。
