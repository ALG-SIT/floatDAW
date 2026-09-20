# Windows ビルドとインストーラー

Float DAW を Windows 向けにビルドし、配布用インストーラー（NSIS 形式の `.exe` と MSI）を
生成する手順。macOS 版の `.app` / `.dmg` も同じ設定・同じ workflow から作られる。

## 1. 前提条件

Windows 上でのネイティブビルドのみをサポートする。

| 要件 | 補足 |
| --- | --- |
| Visual Studio Build Tools の「C++ によるデスクトップ開発」 | `link.exe` と Windows SDK ヘッダ。`aws-lc-sys`（reqwest の TLS）と `blake3` が C/アセンブラをコンパイルするため必須 |
| Rust stable + `x86_64-pc-windows-msvc` | `rustup target add x86_64-pc-windows-msvc` |
| Node.js 22 以上 / npm | パッケージマネージャは npm 固定（pnpm/yarn/Bun 禁止） |
| WebView2 ランタイム | 開発機での実行に必要。配布物側はインストーラーが面倒を見る（§4） |

NSIS と WiX（MSI）は Tauri CLI が初回ビルド時に自動ダウンロードするため、事前インストールは不要。

### クロスコンパイルはできない

macOS / Linux から `--target x86_64-pc-windows-msvc` を指定しても成立しない。`aws-lc-sys` が
`windows.h` を、`blake3` が MSVC 向けアセンブラを要求し、いずれも MSVC ツールチェーンの
実体を必要とするため。Windows マシンか `windows-latest` runner を使う。

なお Rust 側のコード自体はクロスチェックを意識して書かれている。ビルドスクリプトで
ターゲット OS を判定する際は `cfg!(target_os = ...)`（= ホストの OS を返す）ではなく
`CARGO_CFG_TARGET_OS` 環境変数を読むこと。

## 2. ローカルでビルドする

```powershell
# 「Developer PowerShell for VS」から実行する
pwsh -File scripts/build_windows_installer.ps1
```

このスクリプトは前提条件を確認してから `npm ci` → `npm run bundle` を実行し、
生成されたインストーラーのパスを表示する。手で叩く場合は同等の手順:

```powershell
cd apps/desktop
npm ci
npm run bundle     # = tauri build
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
（`npm run bundle` は既定 feature のままビルドする）。

## 3. CI でビルドする

`.github/workflows/release.yml` が Windows インストーラーを作る。

- `v*` タグを push すると起動し、draft リリースへ成果物をアップロードする。
- `workflow_dispatch` から手動実行できる。`publish` を false（既定）にすると
  Actions の artifact としてだけ残り、リリースには触らない。

Actions の実行枠を節約するため、意図的に絞ってある。

- PR やブランチ push では回さない。通常の CI（`.github/workflows/ci.yml`）の
  `platform-build (windows-latest)` ジョブが Windows 固有コードのコンパイルを
  既に見ているため、フルビルドを毎回走らせる必要がない。
- macOS の `.app` / `.dmg` はこの workflow では作らない。macOS runner は課金
  レートが 10 倍で、同じものを手元の Mac で `npm run bundle` を叩けば得られる。
  macOS 版を CI で配布したくなったら `runs-on: macos-latest` のジョブを足す。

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

### コード署名

未設定。現状の成果物は署名されておらず、SmartScreen の警告が出る。署名する場合は
`bundle.windows` に `certificateThumbprint` / `digestAlgorithm` / `timestampUrl` を
追加し、証明書を runner に持ち込む。秘密鍵と thumbprint はリポジトリに入れない。

## 5. 現時点の制約

Windows で動かないこと、および未検証の範囲。

- **VST3 SDK ブリッジは Windows 非対応**。`crates/float-vst3` の C++ ブリッジは
  macOS（CFBundle）と POSIX（dlopen）の読み込み経路しか持たない。Windows では
  `LoadLibrary` 経路と `Contents/x86_64-win` のバンドル構成が必要になる。
  それまでは SDK があってもスタブに degrade する（`-ldl` を MSVC へ渡して
  リンクエラーにするよりは degrade させる、という判断）。
  内蔵 DSP・サンプラー・録音再生には影響しない。
- **プラグイン補助バイナリはインストーラーに同梱していない**。
  `float-plugin-host` / `float-vst3-scanner` は開発ツリーの `target/{debug,release}`
  からしか発見されないため、インストール済みビルドでは外部プラグインのホスティングが
  degrade する。同梱するには Tauri の `externalBin` 化と、`current_exe` の兄弟
  ディレクトリを先に見る探索の修正が要る。
- **ASIO は既定で無効**。`float-engine` の `asio` feature は ASIO SDK を必要とする
  （再配布条件があるため既定から外してある）。既定では WASAPI を使う。
- **エージェント検証ツールは Unix ソケット前提**。`floatctl` / `agent_accept.sh` は
  macOS / Linux で動く。Windows での自動受け入れは未整備。

## 6. 検証状況

2026-09-21 時点で、この手順で生成したインストーラーを Windows 実機で起動確認していない。
GitHub Actions が課金停止のため 2026-09-12 以降すべてのジョブが未実行で、最後に
グリーンだったのは 2026-09-08（`platform-build (windows-latest)` を含む）。
実機またはCI で確認できたら本節を更新すること。
