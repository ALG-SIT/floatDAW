# Float DAW

[![CI](https://github.com/maluyuu/floatAIDAW/actions/workflows/ci.yml/badge.svg)](https://github.com/maluyuu/floatAIDAW/actions/workflows/ci.yml)

Float DAWは、人間とAIが同じ編集言語（`Command`）を使って共同制作する、開発中のデジタル・オーディオ・ワークステーションです。UI操作とAI提案を同じ`CommandBus`へ集約し、変更の検証、差分表示、権限確認、Undo/Redoを一貫させることを中心に設計しています。

> [!WARNING]
> 現在は開発版です。プロジェクト形式、UI、外部連携の互換性は今後変更される可能性があります。重要な制作データは必ず別途バックアップしてください。

## 主な機能

- Rust製オーディオエンジンとTauri 2 / React製デスクトップUI
- オーディオ／MIDI編集、録音、ミキサー、オートメーション、内蔵音源・エフェクト
- CLAP、VST3、AUを見据えた分離型プラグインバックエンド
- WebGL2タイムライン、波形表示、ピアノロール、メーター
- AI Partnerによる編集案の生成と、採用前Draftとしての安全なプレビュー
- MCP stdio / Streamable HTTPによる外部AIクライアント連携（外部操作は`ProposeOnly`）
- ONNXを用いたローカルMLワーカーと、Python製の自己訓練パイプライン
- `.floatproj`プロジェクト（全OSで単一ファイル。旧ディレクトリ形式も開けて、コマンドパレットで単一ファイルへコピー変換できます。[ADR-0107](docs/adr/0107-single-file-project-container.md)、[ADR-0108](docs/adr/0108-single-file-project-on-every-os.md)）、アトミック保存、履歴、復旧

## アーキテクチャ

```text
React / TypeScript UI ── Tauri IPC ── CommandBus ── Project snapshot
                                           ├─────── Audio engine / RT graph
AI Partner / MCP ─────── Tool API ─────────┤
                                           ├─────── Persistence / history
                                           └─────── ML worker / plugin sandbox
```

重要な原則は次の3点です。

1. UIもAIもプロジェクト状態を直接変更せず、必ず`Command`を発行する。
2. 複数Commandは検証と権限判定を経て、すべて成功する場合だけ一括コミットする。
3. リアルタイム音声コールバックでは、ヒープ確保、ロック、ファイルI/O、ブロッキング処理を行わない。

詳細は[アーキテクチャ設計書](docs/float_daw_architecture_v3.md)、[v3.1補遺](docs/float_daw_architecture_v3_1_addendum.md)、[v3.2修正](docs/float_daw_v3_2_pre_implementation_fixes.md)、[v3.3最終パッチ](docs/float_daw_v3_3_final_patch.md)の順に参照してください。個別の判断は[`docs/adr/`](docs/adr/)、実装履歴は[`docs/reports/`](docs/reports/)にあります。

## 必要な環境

- Rust 1.89以上（edition 2024）と`rustfmt` / `clippy`
- Node.js 22とnpm
- Tauri 2が要求するOS別のビルド環境
  - macOS: Xcode Command Line Tools
  - Linux: WebKitGTK 4.1、ALSA、OpenSSL、AppIndicator、librsvg、xdotool開発パッケージ
  - Windows: Microsoft C++ Build ToolsとWebView2
- Python 3.12（workspace全テスト内のONNX fixture生成で使用）

Ubuntu系のCIと同じシステム依存は次のコマンドで導入できます。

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

初回のRustビルドには時間がかかります。OSからマイク、オーディオデバイス、MIDIデバイスへのアクセス許可を求められる場合があります。

`npm run tauri dev`は内部で`npm run dev`（Vite、ポート1420）と`cargo run`（`default-run = "float-desktop"`）を起動します。起動しない場合は、ポート1420を使っている別のdev serverや、`cargo run`が`could not determine which binary to run`と出力していないか（`apps/desktop/src-tauri/Cargo.toml`の`default-run`）を確認してください。GUIなしで起動・操作する手順は`docs/ai/agent_verification_guide.md`（`floatctl launch`）を参照してください。

macOSでAU/VSTを使う開発GUIは、`apps/desktop`から次の経路で起動できます。releaseのUIを埋め込み、Float本体とDock非表示のプラグインhostを独立したアプリ識別子で梱包します。

```bash
npm run gui:launch -- --project /absolute/project.floatproj --non-interactive
```

Codex等からraw `float-desktop` を直接GUI起動すると、親アプリの識別が引き継がれDockに同じアイコンが増える場合があります。詳しい検証条件と既知の制約は[GUIプラグイン監査](docs/reports/2026-10-01-gui-plugin-performance-ux.md)を参照してください。

フロントエンドだけをブラウザで起動する場合は`apps/desktop`で`npm run dev`を実行します。Tauri IPCを必要とする機能はデスクトップ起動時に確認してください。

## 配布用ビルド

`apps/desktop`で`npm run bundle`を実行すると、プラグインホストとVST3スキャナをreleaseビルドしてTauriのsidecarとして同梱し、実行したOSに対応するインストーラーが生成されます（Windows: NSIS形式の`.exe`とMSI、macOS: `.app`と`.dmg`）。`floatctl`と`float-desktop`はapp packageのbinターゲットとして同梱されるため（macOS実`.app`の`Contents/MacOS/`・Windows MSIのFile tableで確認済み）、インストール後はソースcheckout・cargo・npmなしでheadless操作できます（`docs/ai/agent_verification_guide.md`の「インストール済み配布物からの操作」を参照）。macOSではプラグインホストをDock非表示の独立アプリバンドル（`FloatPluginHost.app`）として`Contents/Helpers`へ同梱するため、macOS bundleの生成には必ず`npm run bundle`を指定してください（内部で`prepare-sidecars.mjs`が生成する`sidecars.bundle.conf.json`を`tauri build --config`で読み込みます）。sidecarとmacOS helperの設定は生成済みファイルを用いる梱包時だけ適用し、通常の`cargo build` / `cargo test`は生成物なしで実行できます。インストーラー生成には各OSとも`npm run bundle`を使用してください。成果物はリポジトリルートの`target/release/bundle/`以下に出力されます。


インストール済みアプリの `floatctl guide` は、Codex／Claude Code向けの操作ガイドを
ソースなしで表示します。[同梱ガイド](docs/installed_agent_guide.md)に起動、プラグイン選択、
MIDI制作、パラメータ編集、保存・再起動をまとめています。`describe` と
`get_command_schema` から、そのバージョンが実際に受け付ける編集コマンドを取得できます。

Windowsの前提条件、インストーラーの設定、署名、現時点の制約は[docs/windows_build.md](docs/windows_build.md)を参照してください。Windows版はタグ`v*`のpushまたは手動実行で`.github/workflows/release.yml`がCIでビルドします（macOS版はローカルビルドのみ）。`prepare-sidecars.mjs`は梱包時にstageしたスキャナ実物へ`--capabilities`を実行して
`vst3_sdk_bridge:true` を検証し、`src-tauri/binaries/sidecars.manifest.json`
（`vst3_sdk_bridge`真偽・stageしたファイル一覧）へビルド用の監査記録を保存します。
このmanifestは配布物へ同梱しません。配布物の能力は、同梱の`float-vst3-scanner`
（Windowsでは`float-vst3-scanner.exe`）に`--capabilities`を渡し、`vst3_sdk_bridge:true`を確認します。
bridge不在・検証不可の梱包は既定で
失敗し、`FLOAT_ALLOW_STUB_VST3=1` を付けた開発用の場合のみ警告付きで通します。
配布ビルドでVST3を使うにはビルド時にSDKが必要です。

## テスト

CI相当の基本チェックはリポジトリルートから次の順で実行します。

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

変更範囲ごとの必須チェックとE2Eの注意点は[AGENTS.md](AGENTS.md)を参照してください。

## ディレクトリ構成

| パス | 内容 |
| --- | --- |
| `apps/desktop/` | React UIとTauriデスクトップアプリ |
| `apps/ml-worker/` | ONNX推論を隔離するワーカープロセス |
| `apps/data-factory/` | 合成・学習データ生成CLI |
| `crates/float-core/` | 時間モデル、プロジェクトモデル、Command、CommandBus |
| `crates/float-engine/` | オーディオ／MIDIエンジンとリアルタイムグラフ |
| `crates/float-dsp/` | 内蔵DSP、音源、エフェクト |
| `crates/float-persist/` | `.floatproj`保存、履歴、復旧、マイグレーション |
| `crates/float-tools/` | Tool API、MCP、AI提案境界 |
| `crates/float-plugin*`, `float-{clap,vst3,au}*` | プラグインホスト、アダプター、サンドボックス |
| `training/` | Python訓練・ONNX出力パイプライン |
| `docs/` | 設計、ADR、タスク、実装・検証レポート |

## コントリビューション

複数人での開発ルール、設計上の不変条件、テスト選択、コミット／PRの書き方は[AGENTS.md](AGENTS.md)にまとめています。変更を小さな単位に分け、関連テストと理由がレビュー可能なPRを作成してください。
