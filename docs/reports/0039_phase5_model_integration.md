# Phase 5 訓練モデルの propose/refine への統合 報告書

## 1. ステータスと検証結果

- **完了状態**: すべての受け入れ条件を満たす（PASS）。
- **ビルドとテスト**:
  - `cargo check --workspace`: 警告とエラーなしで成功。
  - `cargo clippy --workspace --all-targets -- -D warnings`: 成功（エラーと警告なし）。
  - `cargo fmt --all --check`: 成功（エラーなし）。
  - `cargo test --workspace`: 32 件すべて成功。
- **変更しない範囲**: `float-engine`（RT）、`float-persist`、`float-datafactory` は変更していない。
- **unsafe**: 追加していない。

---

## 2. 受け入れ条件

| No. | 受け入れ条件 | テスト名 / 実装箇所 | 結果 |
|---|---|---|---|
| 1 | ml-worker が audio-to-parameter モデルを読み込み、param 推論の IPC が往復する。 | `param_inference_job_round_trips_over_ipc`（`apps/ml-worker/tests/supervisor.rs`） | **PASS** |
| 2 | propose 経路が、モデルの候補を ProposeOnly の draft にし、compare_preview の数値差分を返す。 | `propose_fx_chain_applies_model_candidate_and_degrades_when_missing`（`crates/float-tools/tests/tool_api.rs`） | **PASS** |
| 3 | モデルまたは worker がないとき、従来の propose に縮退する。 | 同上（「1. Degrade test」のケースで確認） | **PASS** |
| 4 | 境界規律（§2.4）: 座標を露出しない。注入に対する境界を保つ。ProposeOnly から昇格しない。 | 同上（「3. §2.4 boundary check」のケースで確認。diff に parameters や vector が含まれないことを確認） | **PASS** |
| 5 | `cargo build/test/clippy/fmt --workspace` が PASS する。engine、persist、datafactory は変更しない。 | ワークスペース全体のチェックと `git status` で確認 | **PASS** |

---

## 3. 変更ファイル

### 3.1 IPC メッセージと型定義（crates/float-ml）

- **[crates/float-ml/src/lib.rs](../../crates/float-ml/src/lib.rs)**:
  - モデル定義 `ParamModelSpec` を追加する。
  - 入力と出力の構造体 `ParamInferenceJob`、`ParamInferenceOutput` を追加する。
  - `WorkerRequest::ParamInference` と `WorkerResponse::ParamInference` のメッセージを追加する。
  - `MlWorkerSupervisor::param_inference` メソッドを追加する。

### 3.2 推論処理（apps/ml-worker）

- **[apps/ml-worker/src/main.rs](../../apps/ml-worker/src/main.rs)**:
  - `WorkerState::param_inference` メソッドを追加する。ONNX Runtime を通して、`[1, 18]` の入力テンソル `audio_features` から `[1, 5]` の出力テンソル `fx_parameters` を予測する。
  - `WorkerRequest::ParamInference` のリクエストを処理する。
- **[apps/ml-worker/tests/supervisor.rs](../../apps/ml-worker/tests/supervisor.rs)**:
  - IPC の往復テスト `param_inference_job_round_trips_over_ipc` を追加する。

### 3.3 提案経路への統合（crates/float-tools）

- **[crates/float-tools/src/api.rs](../../crates/float-tools/src/api.rs)**:
  - `ToolApi` に `param_model: Option<ParamModelSpec>` を追加し、`ToolApi::with_param_model` メソッドを追加する。
  - `FxChainProposal` に `use_model: bool` フラグを追加する。
  - `propose_fx_chain` を拡張し、`use_model` が `true` の場合は次の処理を行う。
    1. 対象トラックの音声レンダリング結果から、`extract_model_features` で 18 次元の特徴量ベクトルを抽出する。
    2. ML worker supervisor に `ParamInferenceJob` を送り、5 つのパラメータを予測する。
    3. 予測された `clip_gain_db`、`track_volume_db`、`track_pan`、`eq_low_gain_db`、`eq_mid_gain_db` をもとに、EQ の挿入やパラメータ設定のコマンドを組み立て、提案バッチとして適用する。
    4. モデルまたは worker がない場合は、元の提案バッチをそのまま適用する（縮退動作）。
  - `extract_model_features` ヘルパー関数を `api.rs` に実装する。clippy の規律に合わせ、テストモジュールより前に定義する。
- **[crates/float-tools/src/bin/float-daw.rs](../../crates/float-tools/src/bin/float-daw.rs)**:
  - 環境変数 `FLOAT_PARAM_MODEL` が定義されているときに `with_param_model` を呼び出す。
- **[crates/float-tools/tests/tool_api.rs](../../crates/float-tools/tests/tool_api.rs)**:
  - 統合テスト `propose_fx_chain_applies_model_candidate_and_degrades_when_missing` を追加する。

### 3.4 デスクトップ接続（apps/desktop）

- **[apps/desktop/src-tauri/src/lib.rs](../../apps/desktop/src-tauri/src/lib.rs)**:
  - 環境変数 `FLOAT_PARAM_MODEL` が定義されているときに `with_param_model` を呼び出す。

---

## 4. 境界の維持（§2.4、§9.3）

### 4.1 境界規律（座標とモデル出力を露出しない）

- モデル推論で得られたパラメータ（`fx_parameters` の 5 つの数値など）、中間ベクトル、ONNX の座標といった内部データは、ユーザーに提示される説明（`StructuredDiff`）やメタデータに直接は含まれない。
- ユーザーに提示されるのは、実測に基づいて `compare_preview` が計算した数値の差分（LUFS の変化、周波数帯域のエネルギーの変化など）と、組み立てられた明確な `Command`（EQ のゲイン設定など）だけである。
- テスト `propose_fx_chain_applies_model_candidate_and_degrades_when_missing` 内の `§2.4 boundary check` で、`StoredDraft` の `diff` をシリアライズした結果に `"parameters"` や `"vector"` などのモデル内部の出力が含まれないことを確認し、成功した。

### 4.2 注入に対する境界と採用の決定（§9.3）

- モデルの出力は、候補と方向の仮説としてのみ扱う。権限は昇格しない。
- 採用の決定は、従来どおり `ProposeOnly` の draft を経由する。最終的な決定は、ユーザーの明示的な選択と、実測による検証（`compare_preview`）の結果に委ねる。
- モデルまたは worker がないときは、エラーを返さず自動的に縮退する。モデルを適用しない従来の propose（実測に基づく情報のみ）として成立する。

---

## 5. 未達と将来の課題

- **実モデルのパラメータ予測の品質**:
  - 今回の対象は、モデルの読み込み、推論 IPC の往復、`float-tools` 側でのコマンド適用による ProposeOnly への接続までである。
  - Ridge 回帰などの audio-to-parameter 予測モデルの精度と、異なる音響空間に対する頑健性は、今後の学習の作業で検証する。

---

## 6. 後続への引き継ぎ

- **実行とデバッグ**:
  - ローカルで実行し統合するときは、環境変数 `FLOAT_ML_WORKER`（ml-worker のバイナリパス）に加えて、`FLOAT_PARAM_MODEL` に学習済みの `audio_to_parameters.onnx` のパスを指定すると、パラメータ推論機能が有効になる。
  - テストでは、`training/smoke.py` が生成する `training/out/smoke/audio_to_parameters.onnx` を fixtures として自動で読み込むため、追加の設定は不要である。
