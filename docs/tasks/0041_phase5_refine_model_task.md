# タスク0041: Phase 5 refine モデル訓練(§9.3 退路の完全昇格)

担当: **Codex**。設計書 §9.3(退路: リスク1 → 退路b「系統A合成データで audio-to-parameter モデルを訓練(LLM2Fx-Tools 型)」の完全昇格。今回は**系統B 実軌跡**を主に使う)/ §4(Draft Lineage と Refine)/ §2.4 境界規律。前提: 0035 統一データセット(`TrainingExample`、provenance=RealTrajectoryB、preference ラベル)、0036 訓練ハーネス(`training/`)、0039 の ml-worker param 推論 + propose 接続、refine journal(`float-persist`)、`refine_draft`(`float-tools`)。

## 0. スコープと境界(厳守)

系統B 実軌跡(refine journal → 0035 データセット)から **refine 調整モデル**を訓練し、ml-worker 推論として載せ、`refine_draft` 経路の**候補提示**へ接続する(§9.3 退路の完全昇格)。変更してよい: `training/`(refine モデル訓練)、`apps/ml-worker`(refine 推論ジョブ)、`crates/float-ml`(IPC 型)、`crates/float-tools`(refine 経路の候補接続)。**`crates/float-engine` RT・`crates/float-persist` の journal 型(読み取りのみ)・`crates/float-datafactory`・desktop 大改変はしない**(desktop 最小可)。

**核:**
1. **refine 調整モデルの訓練**(`training/`): 系統B `TrainingExample`(before 実測 + intent 方向 + 適用 batch + preference)から、「現在の状態(before 実測特徴)+ 直近の意図/routing → 次の refine 調整(パラメータ差分)」を予測するモデルを訓練し ONNX 出力。0036 の構造(データローダ / 標準化 / 線形 or 小 MLP / ONNX エクスポート / contract / smoke / pytest)を踏襲。系統B が少量の場合は系統A で補完可。入出力仕様を contract として文書化。seed 決定的。
2. **ml-worker refine 推論ジョブ**: 0027/0039 の ort 基盤を再利用し refine 調整 ONNX をロードして推論する IPC ジョブ。モデルパスは設定(例: `FLOAT_REFINE_MODEL`)。
3. **refine 経路への候補接続**(`float-tools`): `refine_draft` で、モデルが提案する調整を**候補**として扱い、既存の refine routing 検証・ProposeOnly・compare_preview 実測 delta の枠組みに載せる。モデルは「候補・方向の仮説」であり、routing 整合の Core 検証・ユーザー選択・実測検証を必ず通す(§2.4/§4.3)。モデル/worker 不在時は従来の refine で成立(degrade)。

## 1. 不変制約(厳守)

- 変更範囲: training / apps/ml-worker / float-ml / float-tools(+desktop 最小)。engine RT・persist journal 型(読み取りのみ)・datafactory 非改変。
- **§2.4 境界規律**: モデル出力・埋め込み座標を説明に出さない。説明は実測層 + StructuredDiff。モデル候補は refine 候補として提示し実測 delta で見せる。
- **refine routing の Core 検証を迂回しない**: モデルが提案する調整も `RefineRouting`(Replace/Extend/Adjust)整合の Core 検証(0025 の `validate_refine_routing`)を通す。`RoutingViolation` を握りつぶさない。モデルが権限昇格しない。注入境界維持。
- 非RT・非同期・キャッシュ前提。RT/golden 経路にモデル出力を混入させない(非決定領域)。
- `unsafe` なし。**`cargo clippy --workspace --all-targets -- -D warnings` と `cargo fmt --all --check` を必ず通す。** `TMPDIR=/private/tmp` で workspace build/test。desktop を触ったら npm test/tsc/build。訓練は seed 決定的 smoke/pytest。

## 2. 成果物

- `training/` refine モデル訓練(+contract/smoke/pytest)、ml-worker refine 推論ジョブ、float-ml IPC、float-tools refine 候補接続。
- テスト: refine 推論 IPC 往復(fixture/小モデル)/ refine_draft がモデル候補を ProposeOnly + routing 検証込みで扱う / degrade(モデル/worker 不在)/ RoutingViolation 維持 / §2.4 境界 / 注入境界。訓練側は smoke+pytest。
- 報告書 `docs/reports/0041_phase5_refine_model.md`(ステータス・受け入れマトリクス・テスト名・検証結果・§2.4/§4.3/§9.3 境界維持・未達正直列挙・引き継ぎ)。

## 3. 受け入れ条件(テスト名付き)

1. refine 調整モデルが系統B(+補完系統A)から訓練され ONNX 出力、onnxruntime 推論可能(smoke/pytest)。
2. ml-worker refine 推論 IPC 往復。
3. refine_draft がモデル候補を ProposeOnly + routing 整合 Core 検証込みで扱い、compare_preview delta を返す。
4. モデル/worker 不在で従来 refine に degrade。RoutingViolation・注入境界・§2.4 境界維持。
5. `cargo build/test/clippy/fmt --workspace` PASS。engine/persist journal 型/datafactory 非改変(`git status`)。allocation-gated 違反0維持。

## 4. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。§2.4/§4.3/§9.3 境界維持。未達(モデル品質・系統B データ量)。引き継ぎ。作業完了後コミットしないこと。報告書必須。**clippy/fmt を必ず通してから完了とすること。**
