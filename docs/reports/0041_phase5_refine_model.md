# タスク0041 Phase 5 refine モデル統合

ステータス: 実装完了。refine 調整モデルの訓練 smoke、ml-worker refine 推論 IPC、`refine_draft(use_model=true)` の候補接続、degrade、RoutingViolation 維持を確認済み。

## 受け入れマトリクス

| 要件 | 結果 | 検証 |
| --- | --- | --- |
| training 側 refine 契約が固定次元で ONNX を出力する | PASS | `training/refine_contract.py`: 22 入力、5 出力。`training/refine_smoke.py` PASS |
| ml-worker が refine ONNX をロードし IPC 推論する | PASS | `refine_inference_job_round_trips_over_ipc` |
| `refine_draft` がモデル候補を batch_delta に反映し compare_preview delta を返す | PASS | `test_refine_draft_with_model_success_and_degrade_and_routing_violation` |
| モデル/worker 不在時に従来 refine へ degrade する | PASS | 同上 |
| モデル候補も Core routing 検証を必ず通る | PASS | `float_core::validate_refine_routing` 呼び出し維持。Adjust 空 delta は RoutingViolation |
| ProposeOnly を昇格しない | PASS | `refine_draft` は draft/preview 経路のまま。直接 commit なし |
| §2.4 境界を維持する | PASS | モデル/座標を user-facing rationale に出さず、数値出力は候補コマンド化のみ |
| 変更範囲制約 | PASS | training / ml-worker / float-ml / float-tools / desktop 最小に限定。engine RT・persist journal 型・datafactory 非改変 |

## 修正内容

- `crates/float-tools/src/api.rs`
  - `Adjust` routing では呼び出し側 `batch_delta` の形状だけをモデル値で調整し、空 delta を親 batch で埋めて RoutingViolation を隠さないよう修正。
  - `Replace` はモデル候補を置換 batch として生成し、`Extend` は親 prefix を維持した上で候補を追加。
  - `float_core::validate_refine_routing` は迂回せず、モデル候補適用後に必ず実行。
- `crates/float-tools/tests/tool_api.rs`
  - degrade / model success / RoutingViolation が別々の pending parent draft を使うよう修正。
  - worker 実行ファイル名を実際の bin 名 `target/debug/ml-worker` に修正。
  - モデル成功ケースは音声 fixture と実レンダー可能な `SampleRange { 0..2048 }` を使用。
- `apps/ml-worker/tests/supervisor.rs`
  - refine ONNX の IPC 往復テスト `refine_inference_job_round_trips_over_ipc` を追加。

## 検証結果

- `cargo fmt --all`: PASS
- `training_venv/bin/python training/refine_smoke.py`: PASS
- `training_venv/bin/python -m pytest training/test_refine_smoke.py`: PASS, 1 passed
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `TMPDIR=/private/tmp cargo test --workspace`: PASS
- Focused:
  - `TMPDIR=/private/tmp cargo test -p float-tools test_refine_draft_with_model_success_and_degrade_and_routing_violation -- --nocapture`: PASS
  - `TMPDIR=/private/tmp cargo test -p float-ml-worker refine_inference_job_round_trips_over_ipc -- --nocapture`: PASS

## 境界維持

- §2.4: モデル推論値や座標は説明文として露出しない。外部入力はコマンド候補に変換され、既存 validation と preview を通る。
- §4.3: refine は parent draft lineage を保ち、モデル出力は候補であって採用ではない。
- §9.3: refine モデルは退路 b の実装として non-RT ml-worker 経由で利用。worker 不在・推論失敗時は従来 refine に縮退する。
- ProposeOnly 昇格なし: `refine_draft` は提案 draft と compare_preview を返すだけで、権限を上げない。
- RoutingViolation 維持: `Adjust` の空 delta はモデルで合法化せず、Core 検証で拒否される。

## 未達

- モデル品質は smoke/fixture レベル。実データでの精度評価、閾値設計、モデル versioning は次段階。
- 推論失敗時は従来通り degrade するため、製品 UI で「モデル未使用理由」を詳細表示する機能は未実装。

## 引き継ぎ

- 実運用時は `FLOAT_REFINE_MODEL` 等の設定経路で `training/out/.../refine_adjustment.onnx` を指定する。
- ONNX 契約の正は `training/refine_contract.py`。Rust 側は 18 audio features + routing one-hot 3 + preference 1 = 22 入力、5 出力の順序を維持すること。
- `Adjust` のモデル利用を拡張する場合も、呼び出し側 delta の command count/kind/structural identity を Core 検証で維持すること。
