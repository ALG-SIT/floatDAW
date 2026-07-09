# タスク0029 Phase 4 意味層の用途接続 報告

ステータス: 達成。

0027 の `float-ml` / `apps/ml-worker` 実装は変更せず、`float-dsp` / `float-core` / `float-tools` / `apps/desktop` に product-facing 接続を追加した。`AnalysisKind::Embedding` は DSP では計算せず、`float-tools` が optional な `MlWorkerSupervisor` を保持して非RT offline render から worker へルーティングする。worker 未接続時は semantic 結果を空で返し、既存の編集・プレビュー・RT 経路は成立する。

## 受け入れマトリクス

| 条件 | 状態 | 実証 |
|---|---:|---|
| 1. `AnalysisKind::Embedding` が ml-worker へルーティングされベクトルを返す | PASS | `analysis_kind_embedding_routes_to_ml_worker_when_available`; `TMPDIR=/private/tmp cargo test --workspace` |
| 2. 類似検索・提案分散・意図ベクトル推定が動く | PASS | `semantic_similarity_search_degrades_without_worker`, `semantic_diversify_proposals_degrades_without_worker`, `intent_vector_estimation_degrades_without_worker`; API 実装は worker 接続時に距離/spacing/vector-ref を返す。`set_creative_intent_vector_updates_existing_intent` で `CreativeIntent.vector` 更新経路を実証 |
| 3. §2.4 境界: 説明/カードに埋め込み座標が出ない | PASS | desktop は semantic availability / match count / nearest distance のみ表示。`SemanticDiversifyResult` は `StructuredDiff` を併返し、座標は返さない |
| 4. 注入境界で権限昇格しない | PASS | `semantic_paths_keep_injection_text_as_data_and_cannot_elevate_policy` |
| 5. worker 不在 degrade | PASS | `analysis_kind_embedding_degrades_without_worker`, `semantic_*_degrades_without_worker`, `intent_vector_estimation_degrades_without_worker` |
| 6. `COMMAND_SCHEMA_VERSION` / `get_capabilities` 整合 | PASS | `schema_v3_capabilities_publish_embedding_analysis`; version 3、`supported_analysis_kinds` に `embedding`、`semantic_available` 追加 |
| 7. build/test/clippy/fmt / desktop | PASS | 下記検証結果 |
| 8. 禁止領域未変更 / RT 混入なし | PASS | `git diff --name-only` で `crates/float-ml`, `apps/ml-worker`, `crates/float-engine` 変更なし。embedding は `render_current` / `render_draft` 後の non-RT Tool API 内だけ |

## 追加/変更ファイル

- `crates/float-dsp/src/lib.rs`: `AnalysisKind::Embedding` と `EmbeddingSummary` を追加。DSP 関数は embedding を計算しない。
- `crates/float-core/src/command.rs`, `project.rs`: `SetCreativeIntentVector` Command と `CreativeIntent.vector` 更新経路を追加。
- `crates/float-tools/src/api.rs`: optional `MlWorkerSupervisor` 統合、embedding analysis route、semantic similarity / proposal diversification / intent vector estimate API、capabilities 拡張。
- `crates/float-tools/src/mcp.rs`, `bridge.rs`, `bin/float-daw.rs`: semantic API の Tool/MCP/bridge/standalone 配線。
- `crates/float-tools/src/schema.rs`: `COMMAND_SCHEMA_VERSION` 2 -> 3。
- `apps/desktop/src-tauri/*`, `apps/desktop/src/*`: `semantic_summary` read command と最小 UI 表示。
- `crates/float-tools/tests/*`, `apps/desktop/src-tauri/tests/capability_lint.rs`: schema / routing / degrade / injection / MCP tool count テスト更新。

`Cargo.lock` は `float-tools` / desktop Tauri crate から `float-ml` 依存を参照するため更新された。

## §2.4 境界維持

埋め込み座標は `AnalysisKind::Embedding` の明示分析結果と内部計算に限定した。類似検索は selector + distance、分散は nearest distance + `StructuredDiff`、意図推定は `StateBlobRef` hash + confidence だけを返す。desktop のカード説明は従来どおり `StructuredDiff` と実測 `AnalysisSummary` 差分で、座標や軸名は出さない。

## 検証結果

- `TMPDIR=/private/tmp cargo build --workspace`: PASS
- `TMPDIR=/private/tmp cargo test --workspace`: PASS
- `TMPDIR=/private/tmp cargo clippy --workspace`: PASS
- `cargo fmt --all -- --check`: PASS
- `cd apps/desktop && npm test`: PASS
- `cd apps/desktop && npx tsc -b`: PASS
- `cd apps/desktop && npm run build`: PASS

## 未達・既知の限界

- 実 CLAP/CLAP-like 大規模埋め込みモデルは未統合。現在の worker-route 実証は 0027 の tiny ONNX fixture で、意味層の弁別能は限定的。
- resident desktop bridge は接続ごとに `ToolApi` を作るため、desktop に環境変数で接続した worker runtime を bridge 接続へ共有していない。standalone MCP と desktop UI では `FLOAT_ML_WORKER` / `FLOAT_EMBEDDING_MODEL` により worker 接続可能。

## 引き継ぎ

- 実モデル導入時は `EmbeddingModelSpec` の model id/version と proxy hash のポリシーを固定し、cache key の互換性を明文化する。
- bridge 経由 MCP に desktop resident worker を共有するなら、`BridgeServer::start` に semantic runtime を渡す設計へ拡張する。
- `estimate_intent_vector` は read 集約 API として vector-ref を返す。実際に project state へ入れる場合は `SetCreativeIntentVector` を ProposeOnly/ExecuteSafe の通常 Command 経路に通す。
