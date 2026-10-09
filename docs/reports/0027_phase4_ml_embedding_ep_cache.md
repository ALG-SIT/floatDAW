# タスク0027 Phase 4 ML の埋め込み、EP フォールバック、キャッシュ 報告

ステータス：達成

達成した3点は次のとおり。

- ort 実行時の EP 検出：達成。`apps/ml-worker` が ONNX Runtime の実行時プローブを行う。macOS では CoreML を候補にし、全環境で CPU へのフォールバックを capability のハンドシェイクに返す。選択された `selected_execution_provider` も返す。
- 埋め込みの IPC 往復：達成。`EmbeddingJob` は PCM、または wav / proxy のパスを受け取る。テスト用の ONNX モデルで、固定4次元の `f32` ベクトルを返す。
- 内容アドレス方式のキャッシュ（content-addressed cache）：達成。`float-ml` の supervisor は `blake3(proxy_hash + model_id + model_version + ep_id)` 相当の、順序を定めた入力から key を作る。同じ key は worker へ再送しない。

## 受け入れ条件の結果

| 条件 | 結果 | 実証 |
|---|---|---|
| 1. ort 実行時の EP 検出と capability への反映 | 合格 | `runtime_ep_detection_reports_selected_provider` |
| 2. 埋め込みジョブの IPC 往復で、固定次元のベクトルを返す | 合格 | `embedding_job_round_trips_over_ipc_with_fixture_model` |
| 3. 同じ key のキャッシュヒットで再計算しない | 合格 | `embedding_cache_hit_does_not_recompute_same_key` |
| 4. EP の初期化に失敗したら CPU へフォールバックし、host が動き続ける | 合格 | `ep_initialization_failure_falls_back_to_cpu` |
| 5. RT の不変条件を保つ | 合格 | `float-ml` は `float-engine` に依存しない。ML の出力は worker と supervisor の内側に閉じている |
| 6. 変更の範囲 | 合格 | 実装の変更は `crates/float-ml` / `apps/ml-worker` / `Cargo.lock`。この報告を `docs/reports` に加えた |
| 7. build / test / clippy / fmt | 合格 | 下記のコマンド結果 |

## 変更ファイル

- `apps/ml-worker/Cargo.toml`
- `apps/ml-worker/src/main.rs`
- `apps/ml-worker/tests/supervisor.rs`
- `crates/float-ml/Cargo.toml`
- `crates/float-ml/src/lib.rs`
- `crates/float-ml/tests/fixtures/generate_embedding_fixture.py`
- `crates/float-ml/tests/fixtures/tiny_embedding.onnx`
- `Cargo.lock`
- `docs/reports/0027_phase4_ml_embedding_ep_cache.md`

## 実装の要点

- `ort = 2.0.0-rc.12` は `apps/ml-worker` だけに入れた。`float-ml` は ORT（ONNX Runtime）に依存せず、IPC の型、supervisor、キャッシュだけを持つ。
- macOS では、CoreML の session の作成を先に試す。失敗したら CPU の session を明示的に作る。`FLOAT_ML_WORKER_DEBUG_FAIL_ACCEL_EP=1` は、フォールバックのテストに使う。
- フィクスチャの ONNX は、`[1,8]` の入力を `[1,4]` へ投影する最小のモデルである。実際の CLAP モデルの取得と統合は本タスクの範囲外。
- キャッシュは、製品としてビット一致を保証するものではない。EP、ORT のバージョン、アクセラレータのカーネルによって出力は変わりうる。キャッシュヒットは、同じ key の再計算を避けるためだけに使う。

## 検証コマンド

検証では、Cargo と ORT のキャッシュ、TMPDIR、HOME、XDG_CACHE_HOME を `/private/tmp` 配下に向けた（`CARGO_HOME=/private/tmp/cargo-home`、`TMPDIR=/private/tmp`、`HOME=/private/tmp/float-home`、`XDG_CACHE_HOME=/private/tmp/float-cache`）。以下は、この設定で実行したコマンドと結果である。

- `cargo test -p float-ml-worker --tests`：合格
- `cargo clippy -p float-ml-worker --all-targets -- -D warnings`：合格
- `cargo build --workspace`：合格
- `cargo test --workspace`：合格
- `cargo clippy --workspace --all-targets -- -D warnings`：合格
- `cargo fmt --all --check`：合格

## 既知の限界と未達

- 実際の CLAP 音声埋め込みモデルは未統合である。モデルのパス、id、version を差し替えられるところまでを実装した。
- `proxy_hash` は呼び出し側が与える前提である。0029 で Tool API / AnalysisKind と接続する際に、proxy 生成側の hash と接続する。
- CoreML が ORT で利用可能でも、個別のモデルが CoreML に対応していなければ CPU へフォールバックする。capability で選んだ EP と、個別のジョブで実際に使われた EP は異なりうる。そのため、ジョブの応答には実際の `ep_id` を含める。
- ORT の初回のバイナリ取得とキャッシュは、環境に依存する。

## 0029 への引き継ぎ

- 実際の CLAP モデルの統合と、モデルの配布・設定。
- `AnalysisKind::Embedding` と Tool API への公開。
- desktop UI からの非同期の埋め込みジョブの起動と、結果の表示。
- 類似・分散・意図のベクトルなど、意味の層（セマンティック層）の製品での利用。
- proxy 生成側の content hash を `EmbeddingInput.proxy_hash` に接続する。
