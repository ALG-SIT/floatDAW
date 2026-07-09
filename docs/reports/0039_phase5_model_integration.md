# タスク0039: Phase 5 訓練モデル → propose/refine 統合 報告書

## 1. 冒頭ステータス

- **完了ステータス**: すべての受け入れ条件を完了 (PASS)
- **ビルド・テスト検証**:
  - `cargo check --workspace`: 警告・エラーなしでパス
  - `cargo clippy --workspace --all-targets -- -D warnings`: パス (ノーエラー・警告なし)
  - `cargo fmt --all --check`: パス (ノーエラー)
  - `cargo test --workspace`: 完了 (32 passed, すべてのテストが成功)
- **非改変境界**: `float-engine` RT, `float-persist`, `float-datafactory` は改変していないことを確認済。
- **unsafe 使用**: `unsafe` コードの追加なし。

---

## 2. 受け入れ条件マトリクス

| No. | 受け入れ条件 | テスト名 / 実装箇所 | 結果 |
|---|---|---|---|
| 1 | ml-worker が audio-to-parameter モデルをロードし param 推論 IPC が往復。 | `param_inference_job_round_trips_over_ipc` (`apps/ml-worker/tests/supervisor.rs`) | **PASS** |
| 2 | propose 経路がモデル候補を ProposeOnly draft 化し compare_preview 数値 delta を返す。 | `propose_fx_chain_applies_model_candidate_and_degrades_when_missing` (`crates/float-tools/tests/tool_api.rs`) | **PASS** |
| 3 | モデル/worker 不在で従来 propose に degrade。 | 同上（「1. Degrade test」ケースにて検証） | **PASS** |
| 4 | §2.4 境界(座標非露出)・注入境界・ProposeOnly 昇格なし。 | 同上（「3. §2.4 boundary check」ケースにて検証。diff 内に parameters や vector が露出していないことを確認） | **PASS** |
| 5 | `cargo build/test/clippy/fmt --workspace` PASS。engine/persist/datafactory 非改変。 | ワークスペース全体チェック & `git status` 実行により確認 | **PASS** |

---

## 3. 追加/変更ファイル

### 1) IPC メッセージと型定義 (crates/float-ml)
- **[crates/float-ml/src/lib.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-ml/src/lib.rs)**:
  - モデル定義 `ParamModelSpec` を追加。
  - 入力/出力構造体 `ParamInferenceJob`, `ParamInferenceOutput` を追加.
  - `WorkerRequest::ParamInference`, `WorkerResponse::ParamInference` メッセージを追加。
  - `MlWorkerSupervisor::param_inference` メソッドを追加。

### 2) 推論処理実装 (apps/ml-worker)
- **[apps/ml-worker/src/main.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/ml-worker/src/main.rs)**:
  - `WorkerState::param_inference` メソッドを追加。ONNX Runtime を経由して `[1, 18]` の入力テンソル `audio_features` から `[1, 5]` の出力テンソル `fx_parameters` を予測する処理を実装。
  - `WorkerRequest::ParamInference` リクエストのハンドリングを追加。
- **[apps/ml-worker/tests/supervisor.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/ml-worker/tests/supervisor.rs)**:
  - IPCの往復テスト `param_inference_job_round_trips_over_ipc` を追加。

### 3) 提案経路への統合 (crates/float-tools)
- **[crates/float-tools/src/api.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-tools/src/api.rs)**:
  - `ToolApi` に `param_model: Option<ParamModelSpec>` を追加。
  - `ToolApi::with_param_model` メソッドを追加。
  - `FxChainProposal` に `use_model: bool` フラグを追加。
  - `propose_fx_chain` メソッドを拡張し、`use_model` が `true` の場合に以下の処理を実行：
    1. 対象トラックの音声レンダリング結果から `extract_model_features` ヘルパーにより18次元特徴量ベクトルを抽出。
    2. ML worker supervisor へ `ParamInferenceJob` を送信して 5 つのパラメータを予測。
    3. 予測された `clip_gain_db`、`track_volume_db`、`track_pan`、`eq_low_gain_db`、`eq_mid_gain_db` に基づいて EQ 挿入やパラメータ設定などのコマンドを動的構築し、提案バッチとして適用。
    4. モデルまたは worker が存在しない場合は、元の提案バッチをそのまま適用するよう `degrade` (縮退動作) を保証。
  - `extract_model_features` ヘルパー関数を `api.rs` 内に実装（clippy 規律に従い、テストモジュールの手前に定義）。
- **[crates/float-tools/src/bin/float-daw.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-tools/src/bin/float-daw.rs)**:
  - 環境変数 `FLOAT_PARAM_MODEL` が定義されている場合に `with_param_model` を呼び出すように変更。
- **[crates/float-tools/tests/tool_api.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-tools/tests/tool_api.rs)**:
  - 統合テスト `propose_fx_chain_applies_model_candidate_and_degrades_when_missing` を追加。

### 4) デスクトップ接続 (apps/desktop)
- **[apps/desktop/src-tauri/src/lib.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/lib.rs)**:
  - 環境変数 `FLOAT_PARAM_MODEL` が定義されている場合に `with_param_model` を呼び出すように変更。

---

## 4. §2.4 / §9.3 境界維持の検証結果

### 1) §2.4 境界規律 (座標・モデル出力非露出の原則)
- モデル推論で得られたパラメータ (例えば `fx_parameters` の5つの数値など) や中間ベクトル、ONNX 座標といった非決定的なデータそのものは、ユーザーに提示される説明 (`StructuredDiff`) やメタデータに直接露出されません。
- ユーザーに提示されるのは、実測グラウンディングから計算された `compare_preview` による数値 delta (LUFS の変化、周波数帯域のエネルギー変化など) と、構築された明確な `Command` (例: EQ Gain 設定など) のみです。
- テスト `propose_fx_chain_applies_model_candidate_and_degrades_when_missing` 内の `§2.4 boundary check` において、`StoredDraft` の `diff` のシリアライズ結果に `"parameters"` や `"vector"` のようなモデル内部出力が一切露出していないことを検証し、パスしています。

### 2) §9.3 注入境界・採用決定プロセスの維持 (退路の昇格)
- モデル出力は「候補・方向の仮説」としてのみ扱われ、権限昇格は行われません。
- 採用決定プロセスは従来どおり `ProposeOnly` draft 経由で行われ、最終決定権はユーザーの明示的な選択、および実測検証 (`compare_preview`) の結果に委ねられます。
- モデル/worker 不在時は、エラーを投げるのではなく自動的に `degrade` し、モデル未適用の従来の propose 経路 (グラウンディング情報のみ) で安全に成立します。

---

## 5. 未達および将来の課題

- **実モデルのパラメータ予測品質**:
  - 本タスクではモデルのロード、推論 IPC 往復、および `float-tools` 側でのコマンド適用による ProposeOnly 接続のみを対象としています。
  - Ridge 回 回帰などの実際の audio-to-parameter 予測モデルの予測精度、および異なる音響空間に対するロバスト性の検証は将来の学習タスクで継続されます。

---

## 6. 引き継ぎ事項

- **実行・デバッグ**:
  - ローカル実行およびインテグレーション時には、環境変数 `FLOAT_ML_WORKER` (ml-worker のバイナリパス) に加えて、`FLOAT_PARAM_MODEL` に訓練済み `audio_to_parameters.onnx` のパスを指定することで、自動的にパラメータ推論機能が有効化されます。
  - テスト実行時には `training/smoke.py` によって生成される `training/out/smoke/audio_to_parameters.onnx` が fixtures として自動読み込みされるため、追加セットアップは不要です。
