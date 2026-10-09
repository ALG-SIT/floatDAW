# Phase 5 refine モデルの統合

ステータス: 実装完了。refine 調整モデルの学習 smoke、ml-worker の refine 推論 IPC、`refine_draft(use_model=true)` による候補の接続、縮退、RoutingViolation の維持を確認済み。

## 受け入れ条件

| 要件 | 結果 | 検証 |
| --- | --- | --- |
| training 側の refine 契約が固定次元の ONNX を出力する | PASS | `training/refine_contract.py`: 入力 22 次元、出力 5 次元。`training/refine_smoke.py` が PASS |
| ml-worker が refine ONNX を読み込み、IPC で推論する | PASS | `refine_inference_job_round_trips_over_ipc` |
| `refine_draft` がモデル候補を batch_delta に反映し、compare_preview の差分を返す | PASS | `test_refine_draft_with_model_success_and_degrade_and_routing_violation` |
| モデルまたは worker がないとき、従来の refine に縮退する | PASS | 同上 |
| モデルの候補も Core の routing 検証を必ず通る | PASS | `float_core::validate_refine_routing` を呼び出す。`Adjust` で空の delta は RoutingViolation になる |
| ProposeOnly から昇格しない | PASS | `refine_draft` は draft と preview の経路のままで、直接 commit はしない |
| §2.4 の境界を保つ | PASS | モデルの値と座標は user-facing の根拠に出さない。数値出力はコマンド候補に変換するだけ |
| 変更範囲の制約 | PASS | 変更は training、ml-worker、float-ml、float-tools、desktop の最小限に限る。engine の RT、persist の journal 型、datafactory は変更しない |

## 実装の仕様

- `crates/float-tools/src/api.rs`
  - `Adjust` の routing では、呼び出し側の `batch_delta` の形状だけをモデルの値で調整する。空の delta を親 batch で埋めることはしない。空の delta で RoutingViolation を隠さないためである。
  - `Replace` はモデル候補から置換用の batch を作る。`Extend` は親の prefix を保ち、候補を追加する。
  - `float_core::validate_refine_routing` は迂回せず、モデル候補を適用した後に必ず実行する。
- `crates/float-tools/tests/tool_api.rs`
  - 縮退、モデル成功、RoutingViolation の各ケースは、それぞれ別の pending parent draft を使う。
  - worker の実行ファイルは bin 名 `target/debug/ml-worker` を指定する。
  - モデル成功のケースは、音声 fixture と、実際にレンダリングできる `SampleRange { 0..2048 }` を使う。
- `apps/ml-worker/tests/supervisor.rs`
  - refine ONNX の IPC 往復テスト `refine_inference_job_round_trips_over_ipc` を追加する。

## 検証結果

- `cargo fmt --all`: PASS
- `training_venv/bin/python training/refine_smoke.py`: PASS
- `training_venv/bin/python -m pytest training/test_refine_smoke.py`: PASS（1 件成功）
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `TMPDIR=/private/tmp cargo test --workspace`: PASS
- 個別テスト:
  - `TMPDIR=/private/tmp cargo test -p float-tools test_refine_draft_with_model_success_and_degrade_and_routing_violation -- --nocapture`: PASS
  - `TMPDIR=/private/tmp cargo test -p float-ml-worker refine_inference_job_round_trips_over_ipc -- --nocapture`: PASS

## 境界の維持

- §2.4: モデルの推論値と座標は説明文に出さない。外部からの入力はコマンド候補に変換し、既存の検証と preview を通す。
- §4.3: refine は親 draft の lineage を保つ。モデルの出力は候補であり、採用ではない。
- §9.3: refine モデルは退路 b として、non-RT の ml-worker 経由で使う。worker がないとき、または推論に失敗したときは、従来の refine に縮退する。
- ProposeOnly からの昇格はない。`refine_draft` は提案の draft と compare_preview を返すだけで、権限は上げない。
- RoutingViolation の維持: `Adjust` で空の delta をモデルで正当化することはしない。Core の検証で拒否する。

## 未達

- モデルの品質は smoke と fixture の水準にとどまる。実データでの精度評価、閾値の設計、モデルのバージョン管理は次の段階で行う。
- 推論に失敗したときは従来どおり縮退する。そのため、製品 UI で「モデルを使わなかった理由」を詳しく表示する機能は未実装である。

## 後続への引き継ぎ

- 実運用では、`FLOAT_REFINE_MODEL` などの設定経路で `training/out/.../refine_adjustment.onnx` を指定する。
- ONNX の契約の正は `training/refine_contract.py` である。Rust 側は、audio features 18 次元、routing の one-hot 3 次元、preference 1 次元の合計 22 入力と、5 出力の順序を保つこと。
- `Adjust` のモデル利用を広げる場合も、呼び出し側の delta について、コマンド数、種類、構造の同一性を Core の検証で保つこと。
