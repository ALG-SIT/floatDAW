# タスク0027: Phase 4 意味層基盤 — 埋め込み推論 + EP フォールバック実行 + content-addressed キャッシュ

担当: **Codex**。対象フェーズ: Phase 4。前提: タスク0026(`crates/float-ml` + `apps/ml-worker` の骨格、コミット `2bae5cb`)の上に積む。設計書 `docs/float_daw_ai_partner_interaction_design.md` §2.3 / §5(EP 配置ポリシー)/ §5.3(非決定性の規律)に対応。

## 0. スコープと境界(厳守)

**本タスクは `crates/float-ml` と `apps/ml-worker` の内部に閉じる。** 製品面(Tool API / `AnalysisKind::Embedding` / desktop UI / `float-tools` / `float-core` / `float-dsp`)には一切触れない(それらは次タスク0029)。理由: 別エージェントが並行して他 crate を触るため、本タスクは float-ml/ml-worker 以外を変更禁止とする。

**核(partial equals failure):**
1. `ort`(ONNX Runtime, Rust バインディング)を `apps/ml-worker` に導入し、**実行時 EP 検出**を実装する(0026 の `EpDetectionMode::StaticDeclaration` を実検出に昇格)。macOS では CoreML(利用可なら)→ CPU のフォールバック連鎖でセッションを構築。検出結果と実際に選択された EP を capability handshake で返す。
2. worker に**埋め込み解析ジョブ**を追加: 入力(PCM もしくは wav/proxy パス)→ ort セッション推論 → 埋め込みベクトル(f32 配列)を返す IPC 往復。
3. **content-addressed 埋め込みキャッシュ**: キー = `blake3(proxy_hash + model_id + model_version + ep_id)`。同一キーは再計算せずキャッシュ返却。キャッシュは非決定領域(§5.3)であり bit 一致を要求しない旨をコードコメント/報告書に明記。

## 1. モデルの扱い(現実的な割り切り)

実運用の CLAP 音声埋め込みモデルの調達は本タスクの対象外。**推論経路・EP・キャッシュを実証するための最小 ONNX モデルをテストフィクスチャとして用意する**こと:
- 例: 小さな ONNX グラフ(入力テンソル→平均プーリング/線形→固定次元ベクトル)を生成する小スクリプト(`pip install onnx --break-system-packages` 等、ネットワーク可)を用意し、生成物をテスト用フィクスチャとして `crates/float-ml/tests/fixtures/` 等に置く。あるいは `ort` で扱える最小モデルを別手段で用意。
- モデル差し替え可能な設計(モデルパス/ID を設定で受ける)にし、実 CLAP モデル統合は 0029/後続へ引き継ぎ。
- ort の API は最新版で変わりやすいので、**必要に応じて web 調査**して現行 API に合わせること。ort のビルド(ダウンロード戦略・CoreML feature)も現行に合わせる。

## 2. 不変制約(違反不可)

- 変更範囲は `crates/float-ml`・`apps/ml-worker`・それらの `Cargo.toml`・ルート `Cargo.lock` のみ。他ファイルを変更しない。
- workspace lint 尊重。`unsafe_code = "forbid"`(ort が unsafe を内部で使うのは依存内なので可、こちら側コードで unsafe を書かない)。
- **RT 聖域不変**: float-ml は RT スレッドから呼ばれない。ml-worker 出力は RT/レンダ/golden 経路に混入しない。埋め込みは非決定・非同期・キャッシュ前提。
- 遅延起動・graceful degradation(worker 不在/クラッシュ時も host 継続)を 0026 から維持。
- EP 検出/初期化が環境要因で失敗した場合、CPU へフォールバックし「遅いが動く」を保証。全 EP 失敗時も static 宣言へ縮退して host は壊れない。

## 3. 成果物

- `apps/ml-worker`: ort 依存追加、実 EP 検出、埋め込みジョブ。
- `crates/float-ml`: 埋め込み IPC 型、EP 実検出 capability、埋め込みキャッシュ(content-addressed)、supervisor 経路。
- テスト: 実 EP 検出(mac で CoreML or CPU が返る)/ 埋め込みジョブ往復(フィクスチャモデル)/ キャッシュヒット(同一キー再計算なし)/ EP 失敗時 CPU フォールバック / 0026 の lifecycle 回帰維持。
- 報告書 `docs/reports/0027_phase4_ml_embedding_ep_cache.md`(ステータス明記・受け入れマトリクス・テスト名・検証コマンド結果・未達正直列挙・0029 引き継ぎ)。
- 必要なら ADR(ort 採用 / EP フォールバック方針 / 埋め込みキャッシュ非決定性境界)を `docs/adr/` に。追加時は報告書に記載。

## 4. 受け入れ条件(報告書でテスト名付き実証)

1. ort 実行時 EP 検出が動き、選択 EP が capability に反映される。
2. 埋め込みジョブが IPC 往復し、固定次元ベクトルを返す(フィクスチャモデル)。
3. content-addressed キャッシュが同一キーで再計算しない。
4. EP 初期化失敗時に CPU フォールバックし host が壊れない。
5. RT 聖域不変(float-engine allocation-gated テスト違反0、float-ml は engine 非依存のまま)。
6. 変更が float-ml/apps/ml-worker/Cargo.lock に限定(`git status` で他 crate 無変更を示す)。
7. `cargo build --workspace` / `cargo test --workspace` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo fmt --all --check` PASS。cargo は必要なら `TMPDIR=/private/tmp` を付ける。

## 5. 報告書書式

冒頭にステータス(達成/部分達成/未達)。核3点それぞれの状態。受け入れマトリクス。追加/変更ファイル一覧。0029 引き継ぎ(実 CLAP モデル統合・AnalysisKind::Embedding・Tool API 露出・類似/分散/意図ベクトル)。正直な未達・既知の限界。

作業完了後コミットしないこと(コミット境界は呼び出し側が管理)。報告書 md 保存必須。
