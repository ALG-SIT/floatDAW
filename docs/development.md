# 開発環境と検証

Float DAWの開発者向けに、起動、配布ビルド、品質ゲートをまとめる。変更時のルールは[AGENTS.md](../AGENTS.md)に従う。

## 必要な環境

- rustupとRust 1.97.0（edition 2024）、`rustfmt` / `clippy`。`rust-toolchain.toml`で自動選択する
- Bun 1.4.4とNode.js 22（Node実行のスクリプト用。配布版のACP接続は、npmが無ければ固定版のNode.jsを自動取得する）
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
git clone https://github.com/ALG-SIT/floatDAW.git
cd floatDAW
rustup component add clippy rustfmt
python3 -m venv training_venv
training_venv/bin/pip install -r training/requirements.txt

cd apps/desktop
bun install --frozen-lockfile
bun run tauri dev
```

音声検索用の`float-sound-embedding`とCandleにはRust 1.97以上が必要である。rustupはリポジトリ内のサブディレクトリでも指定したツールチェーンを選択し、未導入なら初回にダウンロードする。OS全体のデフォルトツールチェーンを変更する必要はない。

初回のRustビルドには時間がかかる。OSからマイク、オーディオデバイス、MIDIデバイスへのアクセス許可を求められる場合がある。

`bun run tauri dev`は最初に`float-plugin-host`と`float-vst3-scanner`をビルドし、その後`bun run dev`（Vite、ポート1420）と`cargo run`（`default-run = "float-desktop"`）を起動する。補助実行ファイルのビルド失敗時は起動を中止する。本体だけを`cargo build -p float-desktop`でビルドしてもプラグインホストは生成されない。直接起動する場合は[Agent検証ガイド](ai/agent_verification_guide.md)の準備コマンドで同じworktree・profileの補助実行ファイルも用意する。

起動しない場合は、ポート1420を使っている別の開発サーバーや、`cargo run`が`could not determine which binary to run`と出力していないか（`apps/desktop/src-tauri/Cargo.toml`の`default-run`）を確認する。GUIなしで起動・操作する手順もAgent検証ガイド（`floatctl launch`）を参照する。

macOSでプラグインを使う開発GUIは、`apps/desktop`から次のコマンドで起動する。Float本体とDock非表示のプラグインホストを、それぞれ独立したアプリ識別子で梱包する。

```bash
bun run gui:launch --project /absolute/project.floatproj --non-interactive
```

`float-desktop`を直接GUI起動すると、親アプリの識別子を引き継いでDockに同じアイコンが増える場合がある。

フロントエンドをブラウザで起動する場合は、`apps/desktop`で`bun run dev`を実行する。Tauri IPCを使う機能の検証にはデスクトップまたは実バックエンドに接続した`floatui`を使う。

## 配布用ビルド

`apps/desktop`で`bun run bundle`を実行する。プラグインホストとVST3スキャナをreleaseビルドし、Tauriのsidecarとして同梱する。WindowsではNSIS形式の`.exe`とMSI、macOSでは`.app`と`.dmg`を生成する。成果物はリポジトリルートの`target/release/bundle/`に出力する。

`floatctl`と`float-desktop`も同梱するため、インストール後はソース、Cargo、npmなしでヘッドレス操作できる。`floatctl guide`で[同梱の操作ガイド](installed_agent_guide.md)を表示し、`describe`と`get_command_schema`で利用可能なコマンドを取得する。

書き出しは、WAVを`hound`、FLACを`flacenc`、M4A（Apple Lossless）を`float-alac`で本体の中でエンコードする。MP3だけはLAME 3.100を静的リンクした`float-mp3-encoder`を別プロセスとして起動する。AACの書き出しには対応しない。設計の理由は[ADR-0114](adr/0114-native-audio-export-encoders.md)を参照する。

`bun run bundle`は`float-mp3-encoder`をreleaseビルドし、動的依存がOSのライブラリだけであること、macOSの最低対応バージョンが11.0以下であること、実際に320 kbit/sのMP3とLAMEタグを書き出せることを検査してから梱包する。LGPLのライセンス文、エンコーダーとLAMEのソース、ビルド手順はアプリの`third-party/lame`リソースに含める。

製品版は本体と同じディレクトリの`float-mp3-encoder`（Windowsでは`.exe`）だけを使う。開発中は`cargo build -p float-mp3-encoder`を実行しておくと、debugビルドの本体とテストが`target/debug`のエンコーダーを使う。別の場所のエンコーダーを使う場合は、debugビルドに限り`FLOAT_MP3_ENCODER_PATH`で指定できる。

macOSのプラグインホストは、独立したアプリバンドル`FloatPluginHost.app`として`Contents/Helpers`へ同梱する。`bun run bundle`は`prepare-sidecars.mjs`が生成する`sidecars.bundle.conf.json`をTauriへ渡す。この設定は梱包時だけに適用し、通常の`cargo build`と`cargo test`はsidecar生成物なしで実行する。

### VST3の配布条件

VST3を使う配布ビルドにはSDKが必要である。`prepare-sidecars.mjs`は梱包するスキャナへ`--capabilities`を実行し、`vst3_sdk_bridge:true`を検査する。結果と梱包対象の一覧を`src-tauri/binaries/sidecars.manifest.json`に記録する。このビルド用記録は配布物へ含めない。

配布物の能力を確認する場合も、同梱の`float-vst3-scanner`（Windowsでは`.exe`）へ`--capabilities`を渡す。ブリッジがない場合や検査できない場合、梱包は失敗する。開発用の`FLOAT_ALLOW_STUB_VST3=1`を指定した場合に限り、警告付きで通す。

### Windowsのリリース

Windows版は`v*`タグのpushまたは手動実行で`.github/workflows/release.yml`からビルドする。macOS版はローカルで梱包する。インストーラーの設定と署名は[Windowsビルドガイド](windows_build.md)を参照する。

### Linuxのリリース

Linux版は同じRelease workflowの`linux-portable` jobが`v*`タグのpushまたは手動実行でビルドする。deb・RPM・AppImageと、debから作る展開版の各チェックサムと受け入れ試験を確認してから配布する。手順の詳細は[Linuxネイティブ配布物ガイド](linux_native_packages.md)と[Linux展開版ガイド](linux_portable.md)を参照する。

### アプリ内更新

対応する配布形式は、設定の「アップデート」から次の版へ更新できる（LinuxのRPM・AppImageは対象外）。リリースごとに対象の配布物を署名し、`latest.json`を一緒に公開する。手順は[アプリ内更新](app_updates.md)に従う。

## テスト

CI相当の基本チェックはリポジトリルートから次の順で実行する。

```bash
cd apps/desktop
bun install --frozen-lockfile
bun run build
bun run test
cd ../..

training_venv/bin/pip install -r training/requirements.txt
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

用途別の追加テスト:

```bash
# ゴールデンWAVの回帰テストだけを実行
cargo test -p float-engine --test engine_integration golden_render_0082::

# MiriでRT共有セルの境界を確認（nightlyが必要）
cargo +nightly miri test -p float-engine \
  --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact

# macOSのTauri E2E
cd apps/desktop
bun run e2e:build
bun run e2e

# Python訓練パイプライン
python3 -m venv /tmp/float-training-venv
/tmp/float-training-venv/bin/pip install -r training/requirements.txt
/tmp/float-training-venv/bin/python -m pytest training
```

### `float-engine`の結合テスト

ネイティブプラグインや実デバイスを使わないテストは`engine_integration`、リアルタイム処理中のメモリ割り当てを調べるテストは`realtime_integration`に追加する。モジュールだけを実行するときは、`--test`にターゲット名を指定し、`golden_render_0082::`のようなモジュール名で絞り込む。`--exact`を使うときは`モジュール名::テスト関数名`を指定する。

実機や専用ヘルパーを使うテスト、テストバイナリ自身を子プロセスで起動するテスト、プロセス共通のトレースやワーカーの上限を検証するテストは、他のテストとの干渉を避けるため別のターゲットに置く。専用feature、Miri、ベンチマークのターゲットも個別に指定して実行する。

変更範囲ごとの必須チェックとE2Eの注意点は[AGENTS.md](../AGENTS.md)を参照する。

### BunとNodeの実行境界

依存はBun 1.4.4の`bun.lock`から`bun install --frozen-lockfile`で導入する。Node.js 22とnpmはNodeスクリプトの実行に引き続き必要。外部ACPアダプターは、システムの`npx`が無い場合に`acp/node_runtime.rs`が取得する固定版Node.jsでも起動する。`bun run test`はVitestとNodeの`node --test`を実行し、Bunのテストランナーには置き換えない。Bunは未信頼依存のlifecycle scriptを停止する。`edgedriver`のinstallは自動実行しない（Edgeドライバを必要とする環境では別途準備・検証する）。`bun pm untrusted`で確認し、無条件に信頼しない。
