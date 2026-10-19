# 開発環境と検証

Float DAWの開発者向けに、起動、配布ビルド、品質ゲートをまとめる。変更時のルールは[AGENTS.md](../AGENTS.md)に従う。

## 必要な環境

- rustupとRust 1.97.0（edition 2024）、`rustfmt` / `clippy`。`rust-toolchain.toml`で自動選択する
- Node.js 22とnpm
- Tauri 2が要求するOS別のビルド環境
  - macOS: Xcode Command Line Tools
  - Linux: WebKitGTK 4.1、ALSA、OpenSSL、AppIndicator、librsvg、xdotool開発パッケージ
  - Windows: Microsoft C++ Build ToolsとWebView2
- Python 3.12（workspace全テスト内のONNX fixture生成で使用）

Ubuntu系のCIと同じシステム依存は次のコマンドで導入できる。

```bash
sudo apt-get update
sudo apt-get install -y \
  libwebkit2gtk-4.1-dev libasound2-dev libxdo-dev libssl-dev \
  libayatana-appindicator3-dev librsvg2-dev
```

## セットアップと起動

```bash
git clone https://github.com/maluyuu/floatAIDAW.git
cd floatAIDAW
rustup component add clippy rustfmt
python3 -m venv training_venv
training_venv/bin/pip install -r training/requirements.txt

cd apps/desktop
npm ci
npm run tauri dev
```

音声検索用の`float-sound-embedding`とCandleにはRust 1.97以上が必要である。rustupはリポジトリ内のサブディレクトリでも指定したツールチェーンを選択し、未導入なら初回にダウンロードする。OS全体のデフォルトツールチェーンを変更する必要はない。

初回のRustビルドには時間がかかる。OSからマイク、オーディオデバイス、MIDIデバイスへのアクセス許可を求められる場合がある。

`npm run tauri dev`は内部で`npm run dev`（Vite、ポート1420）と`cargo run`（`default-run = "float-desktop"`）を起動する。起動しない場合は、ポート1420を使っている別の開発サーバーや、`cargo run`が`could not determine which binary to run`と出力していないか（`apps/desktop/src-tauri/Cargo.toml`の`default-run`）を確認する。GUIなしで起動・操作する手順は[Agent検証ガイド](ai/agent_verification_guide.md)（`floatctl launch`）を参照する。

macOSでプラグインを使う開発GUIは、`apps/desktop`から次のコマンドで起動する。Float本体とDock非表示のプラグインホストを、それぞれ独立したアプリ識別子で梱包する。

```bash
npm run gui:launch -- --project /absolute/project.floatproj --non-interactive
```

`float-desktop`を直接GUI起動すると、親アプリの識別子を引き継いでDockに同じアイコンが増える場合がある。起動条件は[GUIプラグイン監査](reports/2026-10-01-gui-plugin-performance-ux.md)を参照する。

フロントエンドをブラウザで起動する場合は、`apps/desktop`で`npm run dev`を実行する。Tauri IPCを使う機能の検証にはデスクトップまたは実バックエンドに接続した`floatui`を使う。

## 配布用ビルド

`apps/desktop`で`npm run bundle`を実行する。プラグインホストとVST3スキャナをreleaseビルドし、Tauriのsidecarとして同梱する。WindowsではNSIS形式の`.exe`とMSI、macOSでは`.app`と`.dmg`を生成する。成果物はリポジトリルートの`target/release/bundle/`に出力する。

`floatctl`と`float-desktop`も同梱するため、インストール後はソース、Cargo、npmなしでヘッドレス操作できる。`floatctl guide`で[同梱の操作ガイド](installed_agent_guide.md)を表示し、`describe`と`get_command_schema`で利用可能なコマンドを取得する。

FLAC、MP3、M4A、AACの書き出し用に、FFmpeg 9.0.2とLAME 3.100をソースからビルドして同梱する。WindowsとmacOSの利用者によるFFmpegの導入は不要である。`npm run bundle`は公式ソースのSHA-256を検証し、必要なエンコーダーと実際の書き出しを検査してから梱包する。開発機にはbash、make、Cコンパイラ、pkg-config、tarが必要である。WindowsではMSYS2 UCRT64を使う。macOSは11.0以降に対応し、同梱エンコーダーの最低対応バージョンも検査する。具体的な手順は[Windowsビルドガイド](windows_build.md)を参照する。

製品版は本体と同じディレクトリの`ffmpeg`（Windowsでは`ffmpeg.exe`）を使う。debugビルドでは、同梱ファイルがない場合に限り`FLOAT_FFMPEG_PATH`、PATH、macOSの一般的な導入先を探す。WAVは引き続きRustで書き出す。FFmpegとLAMEのライセンス、対応するソースアーカイブ、ビルドスクリプトはアプリの`third-party/ffmpeg`リソースに含める。

macOSのプラグインホストは、独立したアプリバンドル`FloatPluginHost.app`として`Contents/Helpers`へ同梱する。`npm run bundle`は`prepare-sidecars.mjs`が生成する`sidecars.bundle.conf.json`をTauriへ渡す。この設定は梱包時だけに適用し、通常の`cargo build`と`cargo test`はsidecar生成物なしで実行する。

### VST3の配布条件

VST3を使う配布ビルドにはSDKが必要である。`prepare-sidecars.mjs`は梱包するスキャナへ`--capabilities`を実行し、`vst3_sdk_bridge:true`を検査する。結果と梱包対象の一覧を`src-tauri/binaries/sidecars.manifest.json`に記録する。このビルド用記録は配布物へ含めない。

配布物の能力を確認する場合も、同梱の`float-vst3-scanner`（Windowsでは`.exe`）へ`--capabilities`を渡す。ブリッジがない場合や検査できない場合、梱包は失敗する。開発用の`FLOAT_ALLOW_STUB_VST3=1`を指定した場合に限り、警告付きで通す。

### Windowsのリリース

Windows版は`v*`タグのpushまたは手動実行で`.github/workflows/release.yml`からビルドする。macOS版はローカルで梱包する。インストーラーの設定と署名は[Windowsビルドガイド](windows_build.md)を参照する。

## テスト

CI相当の基本チェックはリポジトリルートから次の順で実行する。

```bash
cd apps/desktop
npm ci
npm run build
npm test
cd ../..

training_venv/bin/pip install -r training/requirements.txt
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

用途別の追加テスト:

```bash
# MiriでRT共有セルの境界を確認（nightlyが必要）
cargo +nightly miri test -p float-engine \
  --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact

# macOSのTauri E2E
cd apps/desktop
npm run e2e:build
npm run e2e

# Python訓練パイプライン
python3 -m venv /tmp/float-training-venv
/tmp/float-training-venv/bin/pip install -r training/requirements.txt
/tmp/float-training-venv/bin/python -m pytest training
```

変更範囲ごとの必須チェックとE2Eの注意点は[AGENTS.md](../AGENTS.md)を参照する。
