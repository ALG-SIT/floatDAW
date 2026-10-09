# タスク0029 Phase 4 意味層の用途接続 報告

ステータス: 達成。

0027 の `float-ml` / `apps/ml-worker` の実装は変更せず、`float-dsp` / `float-core` / `float-tools` / `apps/desktop` に製品向けの接続を追加した。`AnalysisKind::Embedding` は DSP では計算しない。`float-tools` が任意（optional）の `MlWorkerSupervisor` を保持し、非RTのオフラインレンダリングから worker へルーティングする。worker に接続していない場合、意味層の結果は空で返す。既存の編集、プレビュー、RT の経路は成立する。

## 受け入れマトリクス

| 条件 | 状態 | 実証 |
|---|---:|---|
| 1. `AnalysisKind::Embedding` が ml-worker へルーティングされ、ベクトルを返す | 合格 | `analysis_kind_embedding_routes_to_ml_worker_when_available`; `TMPDIR=/private/tmp cargo test --workspace` |
| 2. 類似検索、提案の分散、意図ベクトルの推定が動く | 合格 | `semantic_similarity_search_degrades_without_worker`, `semantic_diversify_proposals_degrades_without_worker`, `intent_vector_estimation_degrades_without_worker`。worker に接続している場合、API は距離、間隔（spacing）、vector-ref を返す。`set_creative_intent_vector_updates_existing_intent` で `CreativeIntent.vector` の更新経路を検証 |
| 3. §2.4 の境界：説明とカードに埋め込み座標を出さない | 合格 | デスクトップは semantic の利用可否、一致件数、最近傍の距離だけを表示する。`SemanticDiversifyResult` は `StructuredDiff` を併せて返し、座標は返さない |
| 4. 注入の境界で権限が昇格しない | 合格 | `semantic_paths_keep_injection_text_as_data_and_cannot_elevate_policy` |
| 5. worker がない場合に縮退する | 合格 | `analysis_kind_embedding_degrades_without_worker`, `semantic_*_degrades_without_worker`, `intent_vector_estimation_degrades_without_worker` |
| 6. `COMMAND_SCHEMA_VERSION` と `get_capabilities` が整合する | 合格 | `schema_v3_capabilities_publish_embedding_analysis`。version は 3 で、`supported_analysis_kinds` に `embedding`、`semantic_available` を追加 |
| 7. build / test / clippy / fmt、およびデスクトップ | 合格 | 下記の検証結果 |
| 8. 変更禁止領域の未変更、RT への混入なし | 合格 | `git diff --name-only` で `crates/float-ml`、`apps/ml-worker`、`crates/float-engine` に変更がないことを確認。embedding の処理は `render_current` / `render_draft` の後の非RTのTool API内だけで行う |

## 追加・変更ファイル

- `crates/float-dsp/src/lib.rs`: `AnalysisKind::Embedding` と `EmbeddingSummary` を追加。DSP 関数は embedding を計算しない。
- `crates/float-core/src/command.rs`、`project.rs`: `SetCreativeIntentVector` の Command と `CreativeIntent.vector` の更新経路を追加。
- `crates/float-tools/src/api.rs`: 任意の `MlWorkerSupervisor` の統合、embedding 分析のルート、意味類似検索・提案の分散・意図ベクトル推定の API、capabilities の拡張。
- `crates/float-tools/src/mcp.rs`、`bridge.rs`、`bin/float-daw.rs`: semantic API の Tool / MCP / bridge / standalone への配線。
- `crates/float-tools/src/schema.rs`: `COMMAND_SCHEMA_VERSION` を 2 から 3 へ変更。
- `apps/desktop/src-tauri/*`、`apps/desktop/src/*`: `semantic_summary` の read コマンドと最小限の UI 表示。
- `crates/float-tools/tests/*`、`apps/desktop/src-tauri/tests/capability_lint.rs`: schema、ルーティング、縮退、注入、MCP のツール数のテストを更新。

`float-tools` とデスクトップの Tauri crate が `float-ml` に依存するため、`Cargo.lock` が更新された。

## §2.4 の境界の維持

埋め込み座標は、`AnalysisKind::Embedding` の明示的な分析結果と内部計算に限定した。類似検索は selector と distance、分散は nearest distance と `StructuredDiff`、意図推定は `StateBlobRef` の hash と confidence だけを返す。デスクトップのカードの説明は、従来どおり `StructuredDiff` と実測の `AnalysisSummary` の差分に基づく。座標や軸名は出さない。

## 検証結果

- `TMPDIR=/private/tmp cargo build --workspace`：合格
- `TMPDIR=/private/tmp cargo test --workspace`：合格
- `TMPDIR=/private/tmp cargo clippy --workspace`：合格
- `cargo fmt --all -- --check`：合格
- `cd apps/desktop && npm test`：合格
- `cd apps/desktop && npx tsc -b`：合格
- `cd apps/desktop && npm run build`：合格

## 未達と既知の限界

- 実際の CLAP / CLAP 系の大規模な埋め込みモデルは未統合である。現在の worker 経路の実証は 0027 の tiny ONNX フィクスチャで行っており、意味層の弁別能は限定的である。
- 常駐する desktop の bridge は接続ごとに `ToolApi` を作るため、desktop で環境変数により接続した worker のランタイムを、bridge の接続で共有していない。standalone MCP と desktop UI では、`FLOAT_ML_WORKER` と `FLOAT_EMBEDDING_MODEL` により worker に接続できる。

## 引き継ぎ

- 実モデルを導入するときは、`EmbeddingModelSpec` の model id / version と proxy hash のポリシーを固定し、cache key の互換性を明文化する。
- bridge 経由の MCP で desktop の常駐 worker を共有するには、`BridgeServer::start` に semantic runtime を渡す設計へ拡張する。
- `estimate_intent_vector` は read の集約 API で、vector-ref を返す。実際に project state へ入れる場合は、`SetCreativeIntentVector` を ProposeOnly / ExecuteSafe の通常の Command 経路に通す。
