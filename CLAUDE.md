# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

このリポジトリには詳細な共同開発ルールを記した [AGENTS.md](AGENTS.md) があります。開発者ローカルの `CLAUDE.local.md`（gitignore 対象）が存在する場合、そこに書かれた運用指針（主任開発者・オーケストレーターとしての役割分担など）にも従ってください。**このファイルの内容と矛盾する場合はAGENTS.mdを優先してください。** 以下はAGENTS.mdの要点と、コードから読み取れるアーキテクチャ情報の要約です。

## プロジェクトの目的

Float DAWは「AIが操作できるDAW」ではなく「人間とAIが同じ編集言語を使うDAW」です。UIとAIは共通の`Command`を発行し、`CommandBus`が検証・dry-run・差分生成・権限確認・コミット・履歴を担います。Rust製オーディオエンジン（Tauri 2）+ React/TypeScript製デスクトップUIで構成されます。

設計文書の参照順（後の文書が前の文書を明示的に修正している場合は後者を優先）:
1. `docs/float_daw_architecture_v3.md`
2. `docs/float_daw_architecture_v3_1_addendum.md`
3. `docs/float_daw_v3_2_pre_implementation_fixes.md`
4. `docs/float_daw_v3_3_final_patch.md`
5. 対象領域の`docs/adr/`、`docs/tasks/`、`docs/reports/`

コードと文書が食い違う場合は推測で大きく変更せず、現状をテストで確認し、必要ならADRを追加・更新します。

## 絶対に守る設計境界

- UI、AI、MCPからプロジェクト状態を直接変更しない。必ず既存または新規の`Command`と`CommandBus`を通す。
- Batchはall-or-nothing。検証失敗や権限拒否で部分適用を残さない。
- AI／モデル出力は事実や権限として扱わない。外部MCPは`ProposeOnly`で、信頼済みUIから採用されるまでプロジェクトへ反映しない。
- `project.json`が現在状態の正、メディア／プラグインstate blobは再生可能状態、`history.jsonl`は監査・Undo補助。
- 時間変換は`float-core`の`BeatTick` / `SampleTime`と変換APIで行う（各層で再実装しない）。
- RTオーディオコールバックでは、ヒープ確保・ロック・ファイルI/O・ネットワーク・待機・ログ出力など非決定的／ブロッキング処理を行わない。グラフ構築と破棄は非RT側で行う。
- 外部依存は既存Adapter境界（audio backend、renderer、plugin backendなど）を越えて拡散させない。
- `e2e` featureはテスト専用。リリースビルドで有効化しない。
- unsafeを追加しない（`unsafe_code = "forbid"`をworkspace lintで強制）。FFIやOS APIで不可避な場合は既存の許可された境界内に最小化し、安全条件をコメントとテストで示す。

## リポジトリ構成

Cargo workspace（`Cargo.toml`）+ npm（`apps/desktop`）のハイブリッド構成。

| パス | 領域 | 責務 | 変更時の主な確認 |
| --- | --- | --- | --- |
| `crates/float-core` | データモデル | 時間、`Command`、`CommandBus` | schema roundtrip、validation、Undo、property test |
| `crates/float-engine` | RTグラフ | 再生、録音、MIDI | allocation gate、bit-exact／音声パス、Miri |
| `crates/float-dsp` | DSP | 内蔵DSP／音源 | 決定性、ステレオ／境界入力、無割り当て |
| `crates/float-persist` | 永続化 | 保存、履歴、migration | roundtrip、atomic save、recovery、旧schema |
| `crates/float-tools` | AI境界 | Tool API、MCP、提案 | capability schema、権限、注入境界、degrade |
| `crates/float-plugin*`, `float-{clap,vst3,au,self-clap}*` | プラグイン | CLAP/VST3/AUホストとsandbox | crash隔離、state roundtrip、PDC、SDK有無のdegrade |
| `crates/float-ffi`, `float-media`, `float-ml` | 補助 | FFI、メディアデコード/リサンプル、ML連携 | — |
| `apps/desktop/src-tauri` | アプリ統合 | IPC、OS境界、Tauriコマンド、Automation RPC | command capability、起動、引き継ぎ、security |
| `apps/desktop/src` | React UI | 状態投影、WebGL2タイムライン/ピアノロール | Vitest、TypeScript、production build |
| `apps/ml-worker` | MLワーカー | ONNX推論の隔離プロセス | I/O contract、worker不在時degrade |
| `apps/data-factory` | データ生成 | 合成・学習データ生成CLI | — |
| `training` | 訓練 | Python訓練パイプライン、ONNX出力 | pytest/smoke、I/O contract |

## ビルド・テストコマンド

### CI相当の必須チェック（フルリポジトリ）

```bash
cd apps/desktop
npm ci
npm run build
npm test
cd ../..

training_venv/bin/pip install -r training/requirements.txt   # 初回は python3 -m venv training_venv
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

GitHub ActionsはLinux最新stable Rust + Python 3.12で実行。`cargo test --workspace`はONNX fixtureを生成するテストを含むため`training/requirements.txt`の導入が必須。warningはCIではエラー。push後は必ずActionsの結果を確認する。

### 変更範囲別

```bash
# Rustのみ（単一クレート）
cargo test -p <package>
cargo clippy -p <package> --all-targets -- -D warnings
# → 完了前にworkspace全体でも実行

# フロントエンドのみ
cd apps/desktop && npm test && npm run build
# IPC型やTauriコマンドを変えた場合は対応するRustテストも実行

# RT／共有メモリ変更時のMiri gate
cargo +nightly miri test -p float-engine \
  --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact

# Tauri E2E（macOSのみ）
cd apps/desktop && npm run e2e:build && npm run e2e
# `e2e` featureを製品ビルドに混ぜない。実行前後に残留プロセスと生成物を確認

# Python／ONNX
python3 -m venv training_venv && training_venv/bin/pip install -r training/requirements.txt
training_venv/bin/python -m pytest training
# I/O名、shape、dtype、特徴量順を変更したらRust側workerとの契約テストも更新

# plugin／実機依存
# SDK・プラグイン・オーディオ/MIDI機器がない場合のdegradeテストを必須とし、実機未確認はPRに明記
```

`apps/desktop/src-tauri`またはRust crateを変更した場合は最低限、対象crateの`cargo fmt -- --check`、`cargo clippy --all-targets -- -D warnings`、対象テストを実行する。`apps/desktop/src`のみの変更では最低限`npm run build`と`npm test`を実行する。

### エージェント単独での動作検証（人間の目・耳・手に依存しない）

公式手順は `docs/ai/agent_verification_guide.md`。要点:

- ヘッドレス起動: `floatctl launch --project P --new-project --no-audio --http-port 0` → `floatctl --project P <Tauriコマンド名> '<params JSON>'`。メソッド名は`commands.rs`のTauriコマンドと同名で、契約テスト`apps/desktop/src-tauri/tests/automation_contract.rs`が欠落を検出する。**Tauriコマンドを追加・変更したら`automation.rs`のdispatchと`METHODS`も同じPRで更新する。**
- GUIが必要な場合も`--project P --non-interactive`（＋`--automation`）でダイアログを出さない。`boot.rs` / `headless.rs`に`dialog()`や`tauri::`を持ち込まない（`tests/boot_non_interactive.rs`が検査）。
- 実際の音声出力は`floatctl … capture out.wav --seconds N`（RTコールバック末尾のマスター出力タップ、bit-exact）で保存し、`float-audio-lab analyze` / `compare`で数値化する。決定的な比較はオフラインレンダ（`render_preview` / `compare_preview`）。
- UIの描画・操作は`apps/desktop`で`npm run floatui -- --project P open|snapshot|screenshot|click|dom|console`。`snapshot`と`floatctl state`の突き合わせでバックエンドと表示の一致を判定する。
- 標準ゲート: `scripts/agent_accept.sh`（headless一括受け入れ、CIの`agent-acceptance` jobと同一）、`scripts/plugin_degrade_matrix.sh`（`FLOAT_DISABLED_PLUGIN_BACKENDS`によるdegrade確認）、`cargo test -p float-engine --test golden_render_0082`（ゴールデンWAV回帰。意図したDSP変更は`FLOAT_UPDATE_GOLDEN=1`で更新しPRに説明）。
- 報告書には実行した`floatctl` / `floatui` / `float-audio-lab`の手順と数値（peak/rms/dropped/xrun、track数、revision）、スクリーンショットのパスを貼る。「動くはず」を成功扱いにしない。

## worktreeと依存関係の注意

- `node_modules/`、Rustの`target/`、Python venv、生成物はworktree間で共有・流用した前提にしない。新しいworktreeでは`apps/desktop`で`npm ci`を実行する（npm固定、pnpm/yarn/Bun禁止）。
- 並行するworktreeでdev serverを起動する場合、Viteの標準ポート`1420`を共有しない（`npm run dev -- --port <未使用ポート>`）。
- Tauri E2Eの実行前後には対象worktreeの残留プロセスと`dist/`、`target/`などの生成物を確認する。別worktreeのプロセスや成果物をテスト成功の根拠にしない。

## 実装・レビューの基準

- Rustは`rustfmt`準拠、Clippy warning 0。公開APIには意味のあるdoc commentを付ける。
- TypeScriptはstrict設定を維持し、`any`や型アサーションでIPC契約を迂回しない。
- UIはエンジン状態の投影として扱う。楽観更新を行う場合もcommit失敗、event loss、resyncを処理する。
- Command追加時は型、validation、apply、diff、permission、Undo、capability、serialization、Tool API schema、UI配線の影響を確認する。
- schema変更時は`schema_version`、migration、旧データ読み込み、save/load roundtripを同時に扱う。
- エラーは構造化し、秘密情報、内部パス、外部サービスの本文をそのままUIやログへ出さない。

## Git・コミット・PR

- 通常は最新の`main`から短命ブランチを作成し、直接`main`へpushしない。
- コミットプレフィックスは`feat:`, `fix:`, `docs:`, `test:`, `refactor:`, `chore:`（必要なら`fix(engine): ...`のようにscope付与）。
- rebase、force-push、履歴書き換えは共同作業者への影響を確認してから行う。
- PR本文の必須項目（Summary / Design・Risk / Test plan / UI・Performance / Documentation・Migration）は[AGENTS.md](AGENTS.md)のテンプレートに従う。
- PRはDraftで作成 → GitHub Actionsを通す → Ready for Review → GitHub Copilotにレビューを依頼し指摘を修正 → 指摘が出なくなったら`main`へマージ、の順で進める（詳細は[AGENTS.md](AGENTS.md)の「PRの進め方」）。

## 完了条件

- 要求された振る舞いが実装され、回帰テストがある。
- 対象範囲のテストとCI相当チェックが成功している（GitHub Actionsも確認）。
- 設計・利用手順・migrationが必要なら文書も更新されている。
- `git diff`と`git status`を確認し、秘密情報、生成物、無関係な変更がない。
