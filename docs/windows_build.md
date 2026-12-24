# Windows ビルドとインストーラー

Float DAW を Windows 向けにビルドし、配布用インストーラー（NSIS 形式の `.exe` と MSI）を
生成する手順である。macOSの`.app`と`.dmg`は、Macで`bun run bundle`を実行して作る。

## 1. 前提条件

Windows 上でのネイティブビルドのみをサポートする。

| 要件 | 補足 |
| --- | --- |
| Visual Studio Build Tools の「C++ によるデスクトップ開発」 | `link.exe` と Windows SDK ヘッダ。`aws-lc-sys`（reqwest の TLS）、`blake3`、MP3エンコーダーのLAMEがC/アセンブラをコンパイルするため必須 |
| Rust stable + `x86_64-pc-windows-msvc` | `rustup target add x86_64-pc-windows-msvc` |
| Bun 1.4.4 / Node.js 22 以上 | Bunは依存管理用、Node.js/npmはNodeスクリプト用（ACPはnpmが無ければ固定版Node.jsを自動取得） |
| WebView2 ランタイム | 開発機での実行に必要。配布物側はインストーラーが面倒を見る（§4） |

NSIS と WiX（MSI）は Tauri CLI が初回ビルド時に自動ダウンロードするため、事前インストールは不要。

MP3エンコーダー（`float-mp3-encoder`）は、同梱のLAMEソースをcargoがMSVCでビルドする。MSYS2やFFmpegの導入は不要である。

### クロスコンパイルはできない

macOS / Linux から `--target x86_64-pc-windows-msvc` を指定しても成立しない。`aws-lc-sys` が
`windows.h` を、`blake3` が MSVC 向けアセンブラを要求し、いずれも MSVC ツールチェーンの
実体を必要とするため。Windows マシンで検証する（§2「ローカルplatform検証」）。

なお Rust 側のコード自体はクロスチェックを意識して書かれている。ビルドスクリプトで
ターゲット OS を判定する際は `cfg!(target_os = ...)`（= ホストの OS を返す）ではなく
`CARGO_CFG_TARGET_OS` 環境変数を読むこと。

## 2. ローカルでビルドする

```powershell
# 「Developer PowerShell for VS」から実行する
pwsh -File scripts/build_windows_installer.ps1
```

このスクリプトは前提条件を確認してから `bun install --frozen-lockfile` → `bun run bundle` を実行し、
生成されたインストーラーのパスを表示する。VST3 SDKブリッジは `bun run bundle`
（`prepare-sidecars.mjs` がstageしたスキャナ実物の `--capabilities` を実行して検証）が
既定で必須であり、bridge不在・検証不可の梱包は失敗する。SDK無しの開発用ビルドに限り
`FLOAT_ALLOW_STUB_VST3=1` を指定して警告付きで通す。手で叩く場合は同等の手順:

```powershell
cd apps/desktop
bun install --frozen-lockfile
bun run bundle     # sidecarをreleaseビルドしてからtauri build
```

生成物:

```
target/release/bundle/nsis/Float DAW_<version>_x64-setup.exe
target/release/bundle/msi/Float DAW_<version>_x64_en-US.msi
```

cargo workspace なので、出力先は `apps/desktop/src-tauri/target/` ではなく
リポジトリルートの `target/` になる（前者は後者への symlink で、Windows の
git checkout では symlink が通常ファイルとして展開されるため当てにしない）。

`e2e` feature はテスト専用なので、リリースビルドでは決して有効化しない
（`bun run bundle` は既定 feature のままビルドする）。

Windowsのrelease本体はGUI subsystemでビルドし、起動時にコンソールウィンドウを
表示しない。プラグインホスト・スキャナー・ML workerも`CREATE_NO_WINDOW`で起動する。
開発用debug本体と`floatctl`はコンソールを維持し、headless/MCPのパイプ通信も維持する。
既存のインストールには再ビルドした製品版への更新が必要。
`build_windows_installer.ps1`はrelease生成後に本体とCLIのPE subsystemを検査する。
単独検査は`powershell -File scripts/test_windows_subsystem.ps1`で実行できる。

### ローカルのworkspaceテスト

フロントエンドのビルドと`training/requirements.txt`の導入に加え、self-CLAP fixtureと
テスト用sandbox hostを同じcheckoutで用意する。テスト実行中のGUIは終了させる。

```powershell
cargo build --locked -p float-self-clap -j 2
cargo build --locked -p float-plugin-sandbox --bin float-plugin-host -j 2
$env:FLOAT_SELF_CLAP_PATH = (Resolve-Path target/debug/float_self_clap.dll).Path
$env:FLOAT_PLUGIN_HOST = (Resolve-Path target/debug/float-plugin-host.exe).Path
$env:FLOAT_CAPTURE_WATCHDOG_EVIDENCE_BASE = Join-Path $env:TEMP 'float-capture-tests'
$env:PATH = "$PWD\training_venv\Scripts;$env:PATH"
cargo test --workspace -j 2 -- --test-threads=1
```

CIと同じくテスト本体は直列に実行する。`-j 2`はコンパイルの並列数であり、
`--test-threads=1`の代わりにはならない。Windowsで既定の深い証跡パスを使うとcapture関連の
保存テストが失敗し、短い出力先では成功することを確認した。長い一時パスの影響と推定しているが、
正確なOSエラーは未取得であり、アプリの任意の長いパスでの保存を保証する検証ではない。

### ローカルplatform検証（マージ前）

macOS と Windows の検証は、CI 時間を抑えるため GitHub Actions では行わない。Rust crate や OS 固有コードを変えた PR は、マージ前に手元で次を実行して結果を PR に書く。

```sh
scripts/local_platform_checks.sh               # macOS: cargo check（desktop・tools・plugin・sandbox の bin）と、プラグイン窓のAppKit試験
scripts/local_platform_checks.sh --windows     # macOS に加えて Windows 機でも実行（下の環境変数が必要）
scripts/local_platform_checks.sh --windows-only --ref <commit>
scripts/local_platform_checks.sh --windows --dry-run   # 実行せず PowerShell を表示
```

`--windows` は、次の環境変数（または `--host` `--remote-repo` `--remote-worktree`）で指定した Windows 機へ ssh し、その PowerShell で次を行う。環境変数が未設定ならスクリプトは使い方を表示して終了する。

| 環境変数 | 内容 |
| --- | --- |
| `FLOAT_WINDOWS_HOST` | Windows 機の ssh ホスト名 |
| `FLOAT_WINDOWS_REPO` | Windows 機にある Float DAW の checkout のパス（例 `C:\work\floatdaw`） |
| `FLOAT_WINDOWS_WORKTREE` | 検証用の detached worktree のパス（例 `C:\work\floatdaw-platform-check`） |


1. `FLOAT_WINDOWS_REPO` の checkout で `git fetch origin <sha>` する。この checkout の作業ツリーとブランチは変更しない。
2. 専用の detached worktree（`FLOAT_WINDOWS_WORKTREE`）を作るか、`git checkout --detach <sha>` で更新する。worktree に未コミット変更があれば中止する。
3. 以前の `platform-build (windows-latest)` と同じコマンドを順に実行し、最初の失敗で止める。

```powershell
cargo check -p float-desktop -p float-runtime -p float-tools -p float-plugin -p float-plugin-sandbox --bins
cargo test -p float-plugin-sandbox --lib native_editor::windows_computer::tests::input_is_local_unicode_capable_and_rejects_foreign_focus -- --exact --test-threads=1
cargo test -p float-runtime --lib acp::executable::tests::windows_npm_can_start_in_a_login_terminal -- --exact --ignored --test-threads=1
cargo test -p float-engine --lib service::export_artifact_provenance_tests -- --test-threads=1
$env:STEINBERG_VST3_SDK_DIR = 'missing-vst3-sdk-for-degrade-test'
cargo test -p float-vst3 --lib native_callback_degrade_tests::native_callbacks_reject_without_sdk_and_preserve_dimensions -- --exact
```

Windows 側は commit を origin から取得するため、検証前に push しておく。未コミットの変更は Windows で検証されない。ssh 自動化が使えない場合は、Windows 機の別 worktree で上のコマンドを手で実行する。コマンド一覧は `scripts/test_ci_export_manifest.py` が検査する。

## 3. CI でビルドする

`.github/workflows/release.yml` が Windows インストーラーを作る。

- `v*` タグを push すると起動し、draft リリースへ成果物をアップロードする。
- `workflow_dispatch` から手動実行できる。`publish` を false（既定）にすると
  Actions の artifact としてだけ残り、リリースには触らない。

CI 時間を抑えるため、意図的に絞ってある。

- PR やブランチ push では回さない。通常の CI（`.github/workflows/ci.yml`）は Linux だけで動く。
  Windows 固有コードのコンパイルとテストは、マージ前にローカルの Windows 機で確認する（§2「ローカルplatform検証」）。
- macOS の `.app` / `.dmg` はこの workflow では作らない。macOSの配布物は手元のMacで`bun run bundle`を実行して作る。
  macOS・Windows の検証用 job は CI 時間を抑えるため ci.yml に置かない。

macOSのローカル梱包は、証明書なしでもアプリ全体のresource sealを作るため、
既定でad-hoc署名（`bundle.macOS.signingIdentity = "-"`）を行う。
Developer IDで配布する場合は`APPLE_SIGNING_IDENTITY`で署名identityを指定する。
AUを検査する本体、VST3 scanner、補助プロセスに既存のplugin-host entitlements
（外部plugin libraryのvalidation例外）を設定する。署名後は
`codesign --verify --deep --strict 'Float DAW.app'`で検証する。
ad-hoc署名はnotarizationやGatekeeperの一般配布確認を代替しない。
[TauriのmacOS署名設定](https://v2.tauri.app/distribute/sign/macos/)も参照。

## 4. インストーラーの挙動

`apps/desktop/src-tauri/tauri.conf.json` の `bundle.windows` で設定する。

- **インストールモード**: `both`。ユーザー単位（UAC 不要）とマシン単位（Program Files）を
  インストーラー内で選べる。
- **表示言語**: 英語と日本語。言語選択ダイアログを表示する。
- **WebView2**: `downloadBootstrapper`（サイレント）。未導入の環境では
  インストール時に Microsoft からブートストラッパーを取得する。
  オフライン配布が必要になったら `embedBootstrapper`（約 2MB 増）か
  `fixedRuntime`（約 130MB 増、更新が自動で入らない）へ切り替える。
- **ダウングレード**: `allowDowngrades: true`。拒否すると、戻したいユーザーが
  戻れなくなるため。
- **ファイル関連付け**: `.floatproj`。MSI は WiX 既定の en-US のみ
  （日本語化には追加の `.wxl` が要るため、翻訳するのは NSIS 側だけ）。
  NSIS は `shell\open\command` を `<導入先>\float-desktop.exe "%1"` として登録し、アプリは
  位置引数の `.floatproj` をプロジェクトとして開く。導入後の確認は
  `scripts/verify_windows_file_association.ps1 -InstallDir <導入先> -Shell`
  （レジストリ、位置引数での起動、シェル経由の起動）。Release workflow の
  `windows-installer` job が同じスクリプトを実行する。

### コード署名

署名設定: なし。署名のない成果物はSmartScreenの警告対象になる。署名する場合は
`bundle.windows` に `certificateThumbprint` / `digestAlgorithm` / `timestampUrl` を
追加し、証明書を runner に持ち込む。秘密鍵と thumbprint はリポジトリに入れない。

## 5. プラグインと実行環境

Windowsのプラグイン、梱包、音声backend、自動化を次の条件で扱う。

- **VST3 は Windows (MSVC) で SDK ブリッジ経由でホストできる**。`crates/float-vst3`
  は `STEINBERG_VST3_SDK_DIR`（未設定時は `external/vst3sdk`）に Steinberg VST3 SDK
  （MIT）があれば C++ ブリッジをビルドし、`LoadLibraryExW` で
  `<name>.vst3/Contents/x86_64-win/<name>.vst3` のバンドルと旧形式の単体 DLL の両方を読む。
  SDK が無い場合や GNU ツールチェーンではスタブに degrade する。
  ```powershell
  git clone --depth 1 --recurse-submodules --shallow-submodules `
    https://github.com/steinbergmedia/vst3sdk.git external/vst3sdk
  ```
  SDK 付属のリファレンスプラグイン（AGain/ADelay/note-expression-synth/host-checker）は
  Visual Studio Build Tools 同梱の CMake でビルドし、`FLOAT_VST3_*_BUNDLE` と
  `FLOAT_REQUIRE_VST3_SDK=1` を設定すると SDK 依存テストが skip されずに実行される。
  ```powershell
  cmake -S external/vst3sdk -B target/vst3sdk-win -G "Visual Studio 17 2022" -A x64
  cmake --build target/vst3sdk-win --config Release --target note-expression-synth again adelay host-checker
  ```
- **Windows のプラグイン子プロセス**: 子ホストはメインスレッドで Win32 メッセージを処理し
  （NI の Massive X/Kontakt は必須）、プラグインの stdout をプロトコルから分離し、
  `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` の Job Object に入るため DAW が異常終了しても
  残らない。ネイティブエディタは子プロセスが所有する HWND で開く。スケール対応を
  明示的に返すビューは Per-Monitor DPI v2、非対応・拒否ビューは DPI-unaware の mixed
  hosting で Windows が拡大する。Ozone 10 の OpenGL 描画を含め正しく拡大するため、
  子プロセスの既定は unaware、GUI スレッドは PMv2 とする
  （[ADR-0097](adr/0097-windows-vst3-editor-dpi.md)）。Bitmap 拡大は多少ぼやける。
  複数モニター間の移動・実行中の DPI 設定変更は未検証。
- **プラグイン補助バイナリは同梱される**。`bun run bundle` は
  `float-plugin-host` / `float-vst3-scanner` を対象OS向けにビルドし、Tauriの
  `externalBin` に渡す。`floatctl` と `float-desktop` は app package の全binターゲットとして
  同梱される（macOS 実 `.app` の `Contents/MacOS/` に4バイナリ同居、Windows MSI の File tableに
  `float-desktop.exe` / `floatctl.exe` / `float-plugin-host.exe` / `float-vst3-scanner.exe` を
  それぞれ確認済み）。インストール後はソース・cargo・npmなしでheadless操作できる
  （[エージェント検証手順](ai/agent_verification_guide.md)の「インストール済み配布物からの操作」を参照）。
  インストール済みビルドは実行ファイルと同じディレクトリのsidecarを優先する。
  配布ビルドで VST3 を使うには、ビルド時に SDK が必要。
  梱包時に `prepare-sidecars.mjs` がstageしたスキャナ実物へ `--capabilities` を実行し、
  `vst3_sdk_bridge:true` を検証する。結果は `src-tauri/binaries/sidecars.manifest.json`
  （`vst3_sdk_bridge`・stageしたファイル一覧）へビルド用の監査記録として保存する。
  このmanifestはインストーラーへ同梱しない。bridge不在・検証不可の梱包は既定で失敗し、
  `FLOAT_ALLOW_STUB_VST3=1` を付けた開発用の場合のみ警告付きでstubを通す。
  配布物を受け取ったら、インストール先でPowerShellから
  `.\float-vst3-scanner.exe --capabilities` を実行し、`vst3_sdk_bridge:true` を確認する。
  macOSでは同梱の `Contents/MacOS/float-vst3-scanner --capabilities` を使う。
- **NSISのインストール先は登録値で確認する**。`installMode=both` のMultiUser初期化は
  `$INSTDIR`を選択したユーザー種別の既定値へ設定するため、silent installの `/D=` と
  実際の配置先が一致するとは限らない。CIは `/S /CurrentUser /NS` でインストールし、
  `HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Float DAW` の
  `InstallLocation` にある4exeで厳密なheadless受け入れを行う。
  この登録値は引用符を除いて使う。全ユーザー版は同じキーの `HKLM:` を参照する。
  操作例は [同梱CLIガイド](installed_agent_guide.md) を参照。
- **ASIO は既定で無効**。`float-engine` の `asio` feature は ASIO SDK を必要とする
  （再配布条件があるため既定から外してある）。既定では WASAPI を使う。
- **Windows のエージェント検証は認証付き loopback HTTP**。Unix ソケットは使用しない。
  `floatctl launch --project P --new-project --no-audio --http-port 0` で起動できる。
  `scripts/agent_accept.sh` は Windows の Git Bash でも実行できる。
  UI は `bun run floatui --project P open` で実バックエンドへ接続する。
  詳細は [エージェント検証手順](ai/agent_verification_guide.md) を参照。

## 6. 実機検証の資料

2026-10-02、Windows 11 Home でソースからの debug ビルド、ネイティブ WebView2、
トラック追加、Undo/Redo、保存・再読み込み、48 kHz WASAPI 出力を実機確認した。
NullBackend の `agent_accept.sh` も成功した。詳細な記録は内部の検証による。

同日、release製品ビルドとNSIS/MSIの生成も成功し、開発サーバーなしで同梱UIの
起動・トラック追加・保存・書き出し画面を確認した。

インストール・アンインストール、ASIO、長時間性能は今回未確認。外部 VST3 の実機検証は
内部の検証で行った。
GitHub Actions の実行状況は今回のローカル検証では確認していない。
