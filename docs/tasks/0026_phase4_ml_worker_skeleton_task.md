# タスク0026: Phase 4 入口 — ml-worker 骨格 + 隔離プロセス管理

担当エージェント: **Codex**(理由: 本タスクの核はプロセス隔離・ライフサイクル・IPC・RT 聖域不変というコアリスク/規律/検証重視の作業。breadth ではなく discipline が問われるため）
対象フェーズ: Phase 4 の入口。設計書 `docs/float_daw_ai_partner_interaction_design.md` §5(AI 計算の配置ポリシー / CPU は RT の聖域)、§2.3(意味層=Phase 4)、§5.3(非決定性の規律)、および `float_daw_phase3_5_summary.md` §9「推奨着手順 (2)」に対応する。
作業ブランチ: `main`(直前コミット `7ef1b85` = Phase 3.5 封の上に積む）

-----

## 0. このタスクの狙いと境界(最重要・熟読すること)

Phase 4 の意味層(埋め込み)を将来載せるための**土台=ml-worker の骨格と、それを安全に管理する隔離プロセス機構**だけを作る。**意味層そのもの(埋め込み推論・AnalysisKind::Embedding の製品配線・埋め込みキャッシュ・EP フォールバック実行連鎖)は本タスクの対象外**であり、次タスク 0027 に切り出す。

このタスクの**核(=これが未完なら本タスクは失敗)**は次の 3 点:

1. ml-worker を**独立した子プロセス**として起動・管理する host 側スーパーバイザ(遅延起動 / heartbeat 死活監視 / graceful shutdown / クラッシュ検出と再起動ポリシー)。
2. host ↔ ml-worker の**非RT IPC**(長さ prefix 付き JSON 等、stdio またはローカルソケット)。往復する stub 解析ジョブ(capability handshake + no-op/echo ジョブ)で transport とライフサイクルを実証する。
3. **RT 聖域の不変**: float-engine の RT callback 経路は一切変更しない。ml-worker はRT スレッドから決して呼ばれず、その出力は RT 経路・レンダ結果に混入しない。子プロセスの遅延・クラッシュが host の RT に波及しないことをテストで示す。

上記 3 点を「簡単なサブ作業と抱き合わせて後回しにする」ことを禁じる。**partial equals failure**: 上記 3 点のいずれかが未完なら、報告書に「本タスク未達」と明記すること(取り繕わない)。

### 対象外(0027 以降に切り出す。本タスクで実装しない)
- `AnalysisKind::Embedding` の追加と Tool API / COMMAND_SCHEMA_VERSION への露出(製品面には一切出さない。骨格は内部配管のみ)
- 実際の ONNX 埋め込みモデル推論、埋め込みベクトル生成
- EP フォールバック**実行**連鎖(NPU→GPU→CPU の実処理切替)と content-addressed 埋め込みキャッシュ
- リファレンス類似・提案の意味層分散

-----

## 1. 実装順(依存チェーン)

1. **crate 構成**: worker 本体 `apps/ml-worker`(バイナリ crate)と、host 側管理ロジック `crates/float-ml`(ライブラリ crate)を新設し、`Cargo.toml` workspace members に追加する。float-core / float-engine の RT 純度を汚さないため、host 側管理は既存 RT crate に混ぜず `float-ml` に隔離する。
2. **IPC プロトコル定義**(`float-ml` 内 or 共有モジュール): リクエスト/レスポンスの serde 型。最低限 `Handshake`(worker が自身の capability を返す)と `NoOp`/`Echo`(往復実証)を定義。フレーミングは長さ prefix 付き JSON(改行区切り JSON でも可)。バージョンフィールドを持たせる。
3. **worker 本体** `apps/ml-worker`: 標準入出力(または渡されたソケット)で IPC を待ち受けるループ。起動時に capability(後述)を確定し handshake に応答。no-op/echo を処理。SIGTERM で graceful に終了。**この段階では ort/ONNX 推論を行わない**(capability の EP 列挙は §3 参照)。
4. **host スーパーバイザ** `float-ml`: 遅延起動(初回リクエストまで spawn しない)/ spawn / handshake / heartbeat による死活監視 / graceful shutdown(SIGTERM→timeout→kill)/ クラッシュ検出 + 再起動ポリシー(バックオフ・最大回数・恒久失敗時は「worker 不在」状態へ縮退)。既存 `crates/float-plugin-sandbox/src/lib.rs` の子プロセス管理・heartbeat の作法を**参考にする**(ただしあちらは RT オーディオ用 mmap リング。こちらは非RT 解析用なので mmap 不要、stdio/socket で良い)。
5. **RT 不変性テスト**: (a) `float-ml` の全 API が非RT であること(RT スレッドからの呼び出し経路が存在しないこと)を構造的に担保。(b) worker のクラッシュ/遅延を注入しても host が panic せず縮退動作すること。(c) float-engine 側の既存 allocation-gated テストが不変(違反0)であること。
6. **報告書作成**: `docs/reports/0026_phase4_ml_worker_skeleton.md`(§5 の受け入れ条件を、テスト名・検証コマンド付きで実証。未達は正直に列挙)。

-----

## 2. 不変制約(RT 経路・規律。違反不可)

- workspace lint `unsafe_code = "forbid"` を尊重。新規 crate で unsafe を導入しない(std::process / serde_json フレーミングで実装。mmap 等の unsafe が必要と判断したら、それは設計の誤りなので回避すること)。
- float-engine の RT callback(オーディオコールバック)経路を**変更しない**。ml-worker を RT スレッドから呼ばない。
- ml-worker の出力が RT 経路・レンダ結果・golden/bit-exact テストに**混入しない**(§5.3 決定性の別世界)。ml-worker は非決定領域として扱い、その出力を決定性テストに載せない。
- 全 I/O は非RT(ブロッキング/非同期はRT スレッド外)。遅延起動を守る(初回要求まで子プロセス無し)。
- worker の不在・クラッシュ・遅延は host を破壊してはならない(graceful degradation)。

-----

## 3. capability handshake の内容(骨格レベル)

worker は起動時に自身の能力を確定し handshake で返す。**本タスクでは EP フォールバック実行は作らないが、どの Execution Provider が利用可能かの「検出/列挙」までは行う**(将来 0027 が実行連鎖を載せる土台）。

- 返す情報の例: worker バージョン / IPC プロトコルバージョン / OS / 検出された EP 候補リスト(mac 例: CoreML(ANE)/ CPU、Win 例: DirectML/CUDA / CPU)/ 選択予定 EP(優先順は NPU→GPU→CPU の宣言のみ。実処理切替は 0027)。
- **ort/ONNX Runtime の扱い**: EP 列挙のために `ort` クレートを `apps/ml-worker` に依存追加してよい。ただし、ort のビルドや EP 初期化が環境要因で不安定な場合、**capability は「静的宣言(検出未実施)」に縮退させ、その旨を報告書に 未達 として明記**すること。核(§0 の 3 点)は ort に依存させない設計にすること(ort が落ちても transport/ライフサイクルは成立する）。
- capability は host 側 `get_capabilities` 相当から将来参照可能な形の型にしておく(本タスクでは Tool API への露出は不要。型と host 内保持まで)。

-----

## 4. 成果物(必須)

- 新 crate `apps/ml-worker`(worker バイナリ)と `crates/float-ml`(host 管理)。`Cargo.toml` workspace members 追加。
- IPC 型・スーパーバイザ・worker ループの実装。
- テスト: 遅延起動 / handshake 往復 / no-op(echo) / graceful shutdown / クラッシュ注入時の host 縮退 / RT 不変(engine allocation-gated 違反0 の再確認)。
- 報告書 `docs/reports/0026_phase4_ml_worker_skeleton.md`(受け入れマトリクス・テスト名・検証コマンド結果・**未達の正直な列挙**・0027 への引き継ぎ事項)。
- 必要なら ADR(例: ml-worker のプロセス境界・IPC 方式・非決定性境界を正典化するなら `docs/adr/00NN-*.md`。追加した場合は報告書に記載)。

-----

## 5. 受け入れ条件(報告書でテスト名付きで実証すること)

1. ml-worker が独立子プロセスとして**遅延起動**する(初回要求前は未 spawn をテストで示す)。
2. handshake で worker が capability を返し、host が保持する。
3. no-op/echo ジョブが IPC を往復する。
4. graceful shutdown(SIGTERM→timeout→kill)が動く。
5. worker クラッシュを注入しても host が panic せず、再起動ポリシー(バックオフ/上限/恒久失敗時「不在」縮退)で縮退する。
6. RT 聖域不変: float-engine の既存 allocation-gated テストが違反0のまま(テスト名を列挙)。ml-worker は RT スレッドから呼ばれない(構造的に担保)。
7. ml-worker 出力が golden/bit-exact/レンダ経路に混入しない(境界を明記)。
8. `cargo build --workspace` / `cargo test --workspace` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo fmt --all --check` が PASS。
9. 対象外(§0)に手を出していない(AnalysisKind::Embedding 追加なし / Tool API・COMMAND_SCHEMA_VERSION 不変 / 埋め込み推論・キャッシュ・EP 実行連鎖なし)。

-----

## 6. 検証コマンド(報告書に結果を貼ること)

```
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

加えて、新規テストを個別に列挙(例: `cargo test -p float-ml`、`cargo test -p float-engine <allocation-gated テスト名>`)。

-----

## 7. 報告書の書式(厳守)

- パス: `docs/reports/0026_phase4_ml_worker_skeleton.md`
- 冒頭に「ステータス: 達成 / 部分達成 / 未達」を明記。部分達成・未達の場合は §0 の核 3 点それぞれの状態を書く。
- 受け入れマトリクス(条件 / 状態 / テスト名 or 検証コマンド)。
- 追加/変更ファイル一覧。
- 0027 への引き継ぎ(EP フォールバック実行・埋め込み推論・AnalysisKind::Embedding・キャッシュ・Tool API 露出)。
- 正直な未達・暫定措置・既知の限界。

作業完了後、コミットはせず作業ツリーに差分を残すこと(コミット境界は呼び出し側=Claude が管理する)。報告書 md の保存は必須。
