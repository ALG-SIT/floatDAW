# タスク0041 仕上げ(Codex): refine モデル統合の詰めと検証

前段エージェント(Antigravity)が **タスク0041(refine モデル訓練 → ml-worker 推論 → refine_draft 候補接続)を実装したが、未コミットで作業ツリーに残っており、1件テストが失敗**している。元要件は `docs/tasks/0041_phase5_refine_model_task.md`。既存の実装を活かして完成させること。

## 現状(未コミット差分)
- `training/refine_*.py`(refine 調整モデル訓練 + smoke/pytest)を新規追加。
- `apps/ml-worker/src/main.rs` / `crates/float-ml/src/lib.rs`: refine 推論ジョブ(`RefineInferenceJob` / `RefineModelSpec`)。
- `crates/float-tools/src/api.rs`: `refine_draft(use_model=true)` でモデル出力を候補として batch_delta に反映し、**その後 `float_core::validate_refine_routing` を必ず通す**(routing 迂回なし。ここは維持すること)。
- `crates/float-tools/tests/tool_api.rs`: `test_refine_draft_with_model_success_and_degrade_and_routing_violation` を追加。

## 失敗しているテスト
`cargo test -p float-tools test_refine_draft_with_model_success_and_degrade_and_routing_violation` が
`crates/float-tools/tests/tool_api.rs:1404` の `assert!(refined_with_model.is_ok())` で失敗する。

- 期待: `RefineRouting::Replace` + `use_model=true` でモデル候補による refine が **成功(Ok)**し、compare_preview の delta を返す。
- 実際: Err になっている。
- 疑わしい原因: refine モデルの**入出力次元/特徴量順序の不整合**(api.rs は 22 次元特徴を組み立て `output.parameters.len() == 5` を期待。`training/refine_contract.py` / `refine_model.py` が出力する ONNX の入出力次元と一致しているか)、または model 推論が失敗して batch_delta が空のまま Replace 検証/compare_preview に進み Err、など。`if let Ok(output) = supervisor.refine_inference(job)` で握りつぶしていないか、特徴量次元が contract と一致しているかを確認する。

## やること
1. 失敗原因を特定し修正(モデル I/O 契約 = training 側 contract と api.rs の特徴量組み立て・出力次元を一致させる。fixture/smoke モデルで成功パスが Ok になるように)。**`validate_refine_routing` による routing 整合検証は迂回しない**(モデル候補も Core 検証を通す。Adjust の RoutingViolation テストは維持)。
2. `cargo fmt --all` 適用済み。`cargo clippy --workspace --all-targets -- -D warnings` と `TMPDIR=/private/tmp cargo test --workspace` を**全て緑**にする。training 側は `python training/refine_smoke.py` と pytest が通ること。
3. 報告書 `docs/reports/0041_phase5_refine_model.md` を作成(ステータス・受け入れマトリクス・テスト名・検証結果・§2.4/§4.3/§9.3 境界維持(モデルは候補・routing 検証必須・ProposeOnly 昇格なし)・未達正直列挙・引き継ぎ)。

## 制約
- 変更範囲: training / apps/ml-worker / float-ml / float-tools(+desktop 最小)。**engine RT・persist journal 型・datafactory は非改変**。
- §2.4 境界(モデル/座標を説明に出さない)・注入境界・ProposeOnly 昇格なし・RoutingViolation 維持。allocation-gated 違反0維持。
- 作業完了後コミットしないこと(呼び出し側=Claude が管理)。報告書必須。**clippy/fmt/workspace test を必ず全緑にしてから完了とすること。**
