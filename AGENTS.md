# AGENTS.md

このファイルは、Float DAWを変更する人間およびコーディングエージェント向けの共同開発ルールです。リポジトリ全体に適用します。より深いディレクトリに別の`AGENTS.md`が追加された場合は、そちらがその配下で優先されます。

## プロジェクトの目的

Float DAWは「AIが操作できるDAW」ではなく、「人間とAIが同じ編集言語を使うDAW」です。UIとAIは共通の`Command`を発行し、`CommandBus`が検証、dry-run、差分生成、権限確認、コミット、履歴を担います。

設計の参照順は次のとおりです。

1. `docs/float_daw_architecture_v3.md`
2. `docs/float_daw_architecture_v3_1_addendum.md`
3. `docs/float_daw_v3_2_pre_implementation_fixes.md`
4. `docs/float_daw_v3_3_final_patch.md`
5. 対象領域の`docs/adr/`、`docs/tasks/`、`docs/reports/`

後の文書が前の文書を明示的に修正している場合は、後の文書を優先してください。コードと文書が食い違う場合は推測で大きく変更せず、現状をテストで確認し、必要ならADRを追加または更新します。

## 絶対に守る設計境界

- UI、AI、MCPからプロジェクト状態を直接変更しない。必ず既存または新規の`Command`と`CommandBus`を通す。
- Batchはall-or-nothingにする。検証失敗や権限拒否で部分適用を残さない。
- AI／モデル出力は事実や権限として扱わない。内部Partner・外部MCP・headlessは共通のProduction/Agent APIを使い、認証済みprincipalに付与された権限に従う。外部Agentにも`ExecuteSafe`を付与でき、許可された操作は`CommandBus`経由でプロジェクト本体へ反映できる。権限境界、revision検査、Batchのall-or-nothingは維持する。破壊的操作（Undoで戻せない操作）は対象revisionと正確な内容に束縛した一回限りの明示承認を要する。詳細は[ADR-0109](docs/adr/0109-shared-production-skills-api.md)と[ADR-0132](docs/adr/0132-reversible-edits-need-no-approval.md)。
- `project.json`を現在状態の正、メディア／プラグインstate blobを再生可能状態、`history.jsonl`を監査・Undo補助として扱う。
- 時間変換を各層で再実装しない。`float-core`の`BeatTick` / `SampleTime`と変換APIを使う。
- RTオーディオコールバックでは、ヒープ確保、ロック、ファイルI/O、ネットワーク、待機、ログ出力など非決定的・ブロッキング処理を行わない。グラフ構築と破棄は非RT側で行う。
- 外部依存は既存Adapter境界（audio backend、renderer、plugin backendなど）を越えて拡散させない。
- 認証情報を設定ファイル、ログ、テストfixture、コミットへ平文で残さない。内蔵・外部のAIパートナーでは、利用者のプロバイダ選択、「接続」「送信」などの操作を接続・送信の意思表示とし、別の同意手順は設けない（[ADR-0127](docs/adr/0127-partner-cloud-send.md)）。破壊的操作承認やツール実行権限は維持する。
- `e2e` featureはテスト専用であり、リリースビルドで有効化しない。
- unsafeを追加しない。FFIやOS APIで不可避な場合は、既存の許可された境界内に最小化し、安全条件をコメントとテストで示す。

## 主な領域と責務

| 領域 | 責務 | 変更時の主な確認 |
| --- | --- | --- |
| `crates/float-core` | データモデル、時間、Command、CommandBus | schema roundtrip、validation、Undo、property test |
| `crates/float-engine` | 再生、録音、MIDI、RTグラフ | allocation gate、bit-exact／音声パス、Miri |
| `crates/float-dsp` | 内蔵DSP／音源 | 決定性、ステレオ／境界入力、無割り当て |
| `crates/float-persist` | 保存、履歴、migration | roundtrip、atomic save、recovery、旧schema |
| `crates/float-tools` | Tool API、MCP、提案 | capability schema、権限、注入境界、degrade |
| `apps/desktop/src-tauri` | アプリ統合、IPC、OS境界 | command capability、起動、引き継ぎ、security |
| `apps/desktop/src` | React UI、状態投影、WebGL2 | Vitest、TypeScript、production build |
| `training`, `apps/ml-worker` | 訓練とONNX推論 | pytest/smoke、I/O contract、worker不在時degrade |
| plugin関連crate | CLAP/VST3/AUとsandbox | crash隔離、state roundtrip、PDC、SDK有無のdegrade |

## 開発手順

1. `git status --short --branch`で開始状態を確認し、他人の未コミット変更を上書きしない。
2. 対象の設計、ADR、近い実装、既存テストを読んでから変更する。
3. バグ修正では、可能な限り先に失敗を再現するテストを追加する。機能追加では、正常系だけでなく境界、拒否、Undo、degradeを含める。
4. 変更範囲に合う狭いテストを先に回し、最後にCI相当チェックを実行する。
5. 振る舞い、schema、権限境界、運用手順が変わる場合はREADME、ADR、関連文書を同じPRで更新する。
6. 生成物やローカル状態（`target/`、`node_modules/`、`dist/`、`tmp/`、`artifacts/`、`.floatdaw/`、プロジェクト実データ）をコミットしない。

## 楽曲調査・制作記録の保存先

参考曲の調査、試聴・分析メモ、作曲・編曲の意図、音色やミックスの設定履歴、個別楽曲の制作・納品ログは、Obsidian Vaultの既存の `02_Areas/music-production/` で管理する。リポジトリの `docs/`、`tmp/`、`artifacts/` をこれらの継続的な保存先にせず、Float DAWのコミットへ含めない。音声、プロジェクト実データ、一時的な機械ログは既存の生成物ルールに従う。

リポジトリの `docs/reports/` には、Float DAWの開発に必要な不具合、再現手順、検証条件、測定結果、既知の制約を残す。制作記録と混在した場合は制作部分をVaultへ分け、開発レポートは個人のVaultを参照しなくても理解できる内容にする。製品に同梱するデモの仕様・検証や設計判断は、開発文書としてリポジトリで管理する。

## worktreeと依存関係

- Git worktreeは隔離された作業ディレクトリとして扱う。`node_modules/`、Rustの`target/`、Python venv、生成物はworktree間で共有・流用した前提にしない。
- 新しいworktreeでは、ロックファイルに従い`apps/desktop`で`bun install --frozen-lockfile`を実行する。フロントエンドのパッケージマネージャはBun 1.4.4に固定し、他のlockfileや依存状態を混在させない。
- 並行するworktreeで開発サーバーを起動する場合、Viteの標準ポート`1420`を共有しない。`bun run dev --port <未使用ポート>`のようにworktreeごとに明示的なポートを割り当て、起動済みサーバーを確認してから使う。
- Tauri E2Eの実行前後には、対象worktreeの残留プロセスと`dist/`、`target/`などの生成物を確認する。別worktreeのプロセスや成果物をテスト成功の根拠にしない。

## テスト手順

### GitHub Actionsのレーン選択

CIはDraft PRの作成・更新では、差分に対応するfrontend build/unitとRust fmtだけを実行する。`ready_for_review`でDraft状態が解除されると、選択された検証をすべて実行する。PRの更新時もイベントpayloadの`draft`を見て実行範囲を決める。

CIはfrontend、mocked browser UI、Rust fmt/Clippy/tests、headless backend acceptance、Miri、Python trainingを独立したレーンとして選ぶ。GitHub ActionsはLinuxだけで動かす。macOSとWindowsはrunnerの課金倍率が高いため、Rust crateやOS固有コードを変えたPRはマージ前に`scripts/local_platform_checks.sh --windows`でローカル検証し、結果をPRに書く（`docs/windows_build.md`）。trainingの変更ではPythonテストに加えてworkspace Rust testsを実行し、Rust ONNX契約も検証する。未知のパス、CI・build・依存設定、差分取得失敗、空差分、rename、削除は全レーンを選ぶ。安全なMarkdownだけの差分はselector以外を省略する。workflow自体にはpath filterを付けない。

安全なMarkdownは混在差分からも除外する。Rust crateの変更では、core、DSP、media、persist、pluginなど依存関係の見落としを避けるためMiriも実行する。Rust fmtはOS依存パッケージ導入より前に実行し、Clippy成功後にRust tests、backend、Miriを開始する。rust-testは独立runnerで動くため、Tauri/ALSA system package、Python 3.12とtraining requirements、desktop npm依存とfrontend buildをjob内で用意する。backendの実UI layout sweepもChromiumを必要とし、Playwright cacheをjob内でrestore/installする。Frontend build/unit成功後にmocked browser UIテストを開始する。`CI gate`はselectorを含む必須ジョブの実結果を照合し、失敗・cancelled・予期しないskipを成功として扱わない。

Draft PRはReady for Reviewへ変更する前に全CIを通す必要はない。Ready後は選択されたCI gateを通し、最新headに対するCodexレビューで新しい指摘がないことを確認してからマージする。main pushは通常、差分に対応するレーンを実行する。成功したReady PR runのCI gateが作るversion付き証拠artifactが、mainのcheckout tree、policy fingerprint、必要laneと一致し、GitHub API上のworkflow path、同一repository、source commit tree、run attempt、必要job conclusions、artifact所有runも一致する場合だけ、そのレーンを再利用する。API障害、証拠欠落、期限切れ、tree/policy/lane不一致ではmain検証を実行する。手動dispatchは全レーンを選び、毎週月曜の定期実行もmain全レーンを検証する。

選択、gate、証拠の回帰テストとevent matrixを次で実行する。

```sh
python3 -m unittest discover -s scripts -p 'test_ci*.py'
actionlint .github/workflows/ci.yml .github/workflows/release.yml
```

GitHub Actionsは依存ジョブが失敗またはskipすると後続jobもskipする。aggregate gateは`always()`と明示的な結果照合でこの挙動を補い、必須チェックを安定して報告する。GitHubはworkflow全体をpath filterでskipした場合、required checkをpendingのままにするため、CI workflowにpath filterを付けない。公式仕様は[ジョブの依存関係](https://docs.github.com/en/actions/how-tos/write-workflows/choose-what-workflows-do/use-jobs)と[required status checksのskip動作](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/troubleshooting-required-status-checks)を参照する。

### CI相当の必須チェック

```bash
cd apps/desktop
bun install --frozen-lockfile
bun run build
bun run test
cd ../..

python3 -m venv training_venv  # 初回のみ
training_venv/bin/pip install -r training/requirements.txt
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

GitHub ActionsはLinuxの最新stable RustとPython 3.12で実行されます。`cargo test --workspace`にはONNX fixtureを生成するテストがあるため、`training/requirements.txt`の導入も必須です。ローカルで成功しても、新しいClippy lintやOS条件分岐でCIだけ失敗することがあります。macOSとWindowsはCIで検証しないため、`scripts/local_platform_checks.sh --windows`の結果がマージ前の唯一の確認になります。push後は必ずActionsの結果と失敗ログを確認してください。warningはCIではエラーです。

### 変更範囲別の追加チェック

- Rustのみ: まず`cargo test -p <package>`と`cargo clippy -p <package> --all-targets -- -D warnings`、完了前にworkspace全体。
- フロントエンド: `apps/desktop`で`bun run test`と`bun run build`。IPC型やコマンドを変えた場合は対応するRustテストも実行。
- RT／共有メモリ: allocation-gatedテストに加え、次のMiri gateを実行。

  ```bash
  cargo +nightly miri test -p float-engine \
    --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact
  ```

- Tauri E2E: macOSで`bun run e2e:build && bun run e2e`。`e2e` featureを製品ビルドに混ぜない。実行前後に残留プロセスと生成artifactを確認する。
- Python／ONNX: 専用venvへ`training/requirements.txt`を導入し、`python -m pytest training`を実行。I/O名、shape、dtype、特徴量順を変更する場合はRust側workerとの契約テストも更新。
- plugin／実機依存: SDK、プラグイン、オーディオ／MIDI機器がない場合のdegradeテストを必須とし、実機未確認はPRに明記する。実機結果を自動テスト成功と混同しない。
- 性能変更: debug/release、サンプルレート、buffer size、track数など測定条件とbefore/afterを記録する。偶発的な単発値だけで結論を出さない。

各機能、修正、リファクタリングの完了時に、変更範囲に対応する上記の品質ゲートを実行する。複数タスクを進める場合も、最後にまとめて実行するのではなく、タスクごとに結果を記録して回帰箇所を特定できるようにする。`apps/desktop/src-tauri`またはRust crateを変更した場合は、少なくとも対象crateの`cargo fmt -- --check`、`cargo clippy --all-targets -- -D warnings`、対象テストを実行する。`apps/desktop/src`のみの変更では、少なくとも`bun run build`と`bun run test`を実行する。完了前には、変更内容に応じてCI相当の必須チェックも実行する。

テストを実行できない場合は、未実行のコマンドと理由をPRへ明記します。「通るはず」を成功扱いにしません。ignoredテストは、その前提（実機、live service、release計測など）を満たしたときだけ明示的に実行します。

## エージェント単独での動作検証（人間の確認に依存しない）

人間の目・耳・手を介さずに検証する公式経路は `docs/ai/agent_verification_guide.md` にまとめている。要点:

- ウィンドウもダイアログも出さずに全機能を操作する: `floatctl launch --project P --new-project --no-audio --http-port 0`
  → `floatctl --project P <Tauriコマンド名> '<params JSON>'`。メソッドは `commands.rs` の Tauri コマンドと同名で、
  契約テスト `apps/desktop/src-tauri/tests/automation_contract.rs` が欠落を検出する。
  **Tauri コマンドを追加・変更したら `automation.rs` の dispatch と `METHODS` も同じ PR で更新する。**
- GUI を起動する必要がある場合も `--project P --non-interactive`（＋`--automation`）でダイアログを出さない。
  `boot.rs` / `headless.rs` に `dialog()` や `tauri::` を持ち込まない（`tests/boot_non_interactive.rs` が検査する）。
- 実際に出ている音は `floatctl … capture out.wav --seconds N`（RT コールバック末尾のマスター出力タップ、bit-exact）で保存し、
  `float-audio-lab analyze` / `compare` で数値化する。決定的な比較はオフラインレンダ（`render_preview` / `compare_preview`）。
- UI の描画・操作は `apps/desktop` の `bun run floatui --project P open|snapshot|screenshot|click|dom|console` で、
  本物の React UI を Chromium から実バックエンドに接続して確認する。`snapshot` と `floatctl state` の突き合わせで
  バックエンドと表示の一致を判定する。ネイティブ WKWebView 固有の確認だけ wdio E2E を使う。
- 標準ゲート: `scripts/agent_accept.sh`（headless 一括受け入れ、CI の `agent-acceptance` job と同一）、
  `scripts/plugin_degrade_matrix.sh`（`FLOAT_DISABLED_PLUGIN_BACKENDS` によるプラグイン欠如時の degrade）、
  `cargo test -p float-engine --test engine_integration golden_render_0082::`（ゴールデン WAV 回帰。意図した DSP 変更は `FLOAT_UPDATE_GOLDEN=1` で更新し PR に説明）。
  録音は `floatctl record-audio` / `record-midi`（`file:<wav>` / `midi-inject` 入力）で無人検証する。
  受け入れ条件は `docs/tasks/_acceptance_template.md` の形式で機械判定可能に書く。
- 報告書には、実行した `floatctl` / `floatui` / `float-audio-lab` の手順と数値（peak/rms/dropped/xrun、track 数、revision）、
  スクリーンショットのパスを貼る。「動くはず」を成功扱いにしない。

## 実装・レビューの基準

- Rustは`rustfmt`準拠、Clippy warning 0。公開APIには意味のあるdoc commentを付ける。
- TypeScriptはstrict設定を維持し、`any`や型アサーションでIPC契約を迂回しない。
- UIはエンジン状態の投影として扱う。楽観更新を行う場合も、commit失敗、event loss、resyncを処理する。
- Command追加時は、型、validation、apply、diff、permission、Undo、capability、serialization、Tool API schema、UI配線の影響を確認する。
- schema変更時は`schema_version`、migration、旧データ読み込み、save/load roundtripを同時に扱う。
- エラーは構造化し、秘密情報、内部パス、外部サービスの本文をそのままUIやログへ出さない。
- 新規依存は責務、ライセンス、RT／バイナリサイズ／platformへの影響を説明する。既存機能で足りる依存は追加しない。
- テストを通すためだけの広い`allow`、条件分岐による無効化、閾値の根拠なき緩和はしない。

## Git、コミット、PR

### ブランチとコミット

- 通常は最新の`main`から短命ブランチを作り、直接`main`へpushしない。
- コミットはレビュー可能な論理単位に分ける。コード変更とそのテストは同じコミットに含めてよいが、無関係な整形や生成物を混ぜない。
- 既存履歴に合わせ、`feat:`, `fix:`, `docs:`, `test:`, `refactor:`, `chore:`を先頭に付ける。必要なら`fix(engine): ...`のようにscopeを加える。
- 件名は命令形で変更結果を簡潔に表す。本文には「なぜ」、設計上の判断、互換性や移行上の注意を書く。
- rebase、force-push、履歴書き換えは共同作業者への影響を確認してから行う。他人の変更を無断で巻き戻さない。

### PRタイトル

PRのタイトルと本文は日本語で書いてください（2026-10-04のユーザー指示。今後のPRにも適用）。`fix:`などの種別、コード識別子、コマンド、製品名は元の表記を保ちます。タイトルはコミットと同じ形式を推奨します。

```text
fix(dsp): 最新のClippyでもステレオ処理を維持する
feat(desktop): オートメーションレーンの編集を追加する
docs: 開発者向けのテスト手順を追加する
```

### PR本文

最低限、次の内容を記載してください。

```markdown
## 概要
- 何を、なぜ変更したか

## 設計・リスク
- Command、RT、schema、権限、互換性への影響
- 採用しなかった案や既知の制約（該当時）

## 検証
- [x] 実行したコマンドと結果
- [ ] 未実行の実機／手動確認と理由

## UI・性能
- UI変更の画像・動画、または「該当なし」
- 性能変更の測定条件とbefore/after、または「該当なし」

## 文書・移行
- 更新した文書、schema migration、利用者の作業、または「該当なし」
```

### PRの進め方（マージまで）

リポジトリは`ALG-SIT/floatAIDAW`（2026-12に`maluyuu/floatAIDAW`から移した）。PRは次の順で進める。

1. Draft PRを作り、selectorとDraft用preflightを通す。Readyにする前に全検証を通す必要はない。
2. `ready_for_review`でReadyにし、選択された全レーンと`CI gate`を通す。
3. ReadyにするとCodex（`chatgpt-codex-connector`）が自動でレビューする。修正をpushしたら`@codex review`とコメントして再依頼する。指摘は検証して修正をpushし、スレッドに返信して解決する。push後は選択CIが通ることを確認する。
4. `CI gate`が成功し、最新headのCodexレビューで新しい指摘が出なくなったら`main`へマージする。GitHub Copilotのレビューは使わない（2026-12-11決定。利用枠不足で動かないことが続いたため）。

レビューしやすいよう、大きなPRは責務単位で分割します。PR本文にはファイル一覧ではなく、利用者とシステムに起きる振る舞いの変化を書いてください。Draft PRは未確定事項を早期共有するときに使い、Readyにする前に説明、スクリーンショット、migration情報を揃えます。Ready後に選択CIと最新headのレビューを完了します。

## 完了条件

- 要求された振る舞いが実装され、回帰テストがある。
- 対象範囲のテストとCI相当チェックが成功している。
- GitHub Actionsが成功している。
- 設計、利用手順、migrationが必要なら文書も更新されている。
- `git diff`と`git status`を確認し、秘密情報、生成物、無関係な変更がない。
- PRが変更理由、リスク、検証結果、未確認事項を第三者に説明できる。


## 開発標準 v1.0.0 — Team

[固定版](https://github.com/My-MC/development-standards/tree/9376e72605ff892c4ed0a896f897b03c81121d19)

リポジトリ固有の CONTRIBUTING.md と既存の指示を優先し、矛盾があれば報告する。既存のテストやレビュー条件を緩めない。

## GitHub Flow

1. 既存の Issue とコメント、作業ツリーを確認する。着手前に重複を避けて Issue を立て、目的・原因・対応範囲・完了条件・検証方法を記載する。別の問題は別 Issue にする。
2. 最新の既定ブランチから `fix/123-session` のように種類と短い英語名で分岐する。既定ブランチへの直接 push・履歴の書き換えは禁止。
3. 一つの変更が単独で説明・検証できた時点で差分を確認し、対象だけをコミットする。整形・移動・内部整理・機能変更は分け、各段階でビルドと該当テストを通す。最後にまとめたり `wip` だけで済ませたりしない。長時間作業は節目ごと、原則当日中に作業ブランチへ push。中断時は残件を Draft PR に記録し、stash だけに残さない。秘密情報は含めない。
4. 原則一目的一PR。既定ブランチを base にし、変更点・検証結果・残件と、完了なら `Closes #123`、一部なら `Refs #123` を記載する。
5. 最新の先頭コミットで CI とレビューを確認する。Team は原則第三者1名以上、Personal は自己レビュー可。マージ後は既定ブランチの CI と Issue を確認し、依存するPRのない作業ブランチを削除する。

## Conventional Commits

コミットとPRの題は `type(scope): 日本語の説明`。例: `fix(auth): 期限切れのセッションを拒否する`。範囲は必要に応じて指定する。

|種類|用途|
|---|---|
|feat / fix|機能追加 / 不具合修正|
|docs / style|文書 / 整形|
|refactor / perf|内部整理 / 高速化|
|test / build / ci|テスト / ビルド・依存関係 / CI|
|chore / revert|保守 / 取り消し|

破壊的変更は `feat(api)!: 応答形式を変更する` とし、本文に `BREAKING CHANGE:` と移行方法を書く。

## マージとAI

小さな修正・依存更新など途中の履歴が不要なら Squash Merge。段階を後から追う機能追加・統合は Merge Commit。Rebase Merge は使わない。AI は明示的な許可なくマージ・他PRの取り込み・設定変更をしない。サブエージェントにも同じ条件を渡し、終了時にブランチ・コミット・PR・検証結果・未完了事項を報告する。
