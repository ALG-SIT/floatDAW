# タスク0027 Phase 4 ML embedding / EP fallback / cache 報告

ステータス: 達成

核3点:

- ort 実行時 EP 検出: 達成。`apps/ml-worker` が ONNX Runtime の runtime probe を行い、macOS では CoreML 候補、全環境で CPU fallback を capability handshake に返す。`selected_execution_provider` も返却する。
- 埋め込み IPC 往復: 達成。`EmbeddingJob` で PCM もしくは wav/proxy path を受け、テスト用 ONNX モデルで固定 4 次元 `f32` ベクトルを返す。
- content-addressed cache: 達成。`float-ml` supervisor が `blake3(proxy_hash + model_id + model_version + ep_id)` 相当の順序付き入力で key を作り、同一 key は worker へ再送しない。

## 受け入れマトリクス

| 条件 | 状態 | 実証 |
| --- | --- | --- |
| 1. ort 実行時 EP 検出と capability 反映 | PASS | `runtime_ep_detection_reports_selected_provider` |
| 2. 埋め込みジョブ IPC 往復、固定次元ベクトル返却 | PASS | `embedding_job_round_trips_over_ipc_with_fixture_model` |
| 3. 同一 key cache hit で再計算なし | PASS | `embedding_cache_hit_does_not_recompute_same_key` |
| 4. EP 初期化失敗時 CPU fallback、host 継続 | PASS | `ep_initialization_failure_falls_back_to_cpu` |
| 5. RT 聖域不変 | PASS | `float-ml` は `float-engine` 非依存のまま。ML 出力は worker/supervisor 内に閉じる |
| 6. 変更範囲 | PASS | 実装変更は `crates/float-ml` / `apps/ml-worker` / `Cargo.lock`。本報告書のみ成果物として `docs/reports` に追加 |
| 7. build/test/clippy/fmt | PASS | 下記コマンド結果 |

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

## 実装メモ

- `ort = 2.0.0-rc.12` を `apps/ml-worker` のみに導入した。`float-ml` は ORT に依存せず、IPC 型、supervisor、cache のみを持つ。
- macOS では CoreML session 作成を先に試し、失敗時は CPU session を明示的に構築する。`FLOAT_ML_WORKER_DEBUG_FAIL_ACCEL_EP=1` は fallback テスト用。
- フィクスチャ ONNX は `[1,8]` の入力を `[1,4]` へ投影する最小モデル。実 CLAP モデル調達・統合は本タスク範囲外。
- cache は意図的に非決定領域に置く。EP、ORT version、accelerator kernel により bit 一致は製品契約にしない。cache hit は同一 key の再計算を避けるためのもの。

## 検証コマンド

- `CARGO_HOME=/private/tmp/cargo-home RUSTUP_HOME=/Users/maluyuu/.rustup TMPDIR=/private/tmp HOME=/private/tmp/float-home XDG_CACHE_HOME=/private/tmp/float-cache cargo test -p float-ml-worker --tests` PASS
- `CARGO_HOME=/private/tmp/cargo-home RUSTUP_HOME=/Users/maluyuu/.rustup TMPDIR=/private/tmp HOME=/private/tmp/float-home XDG_CACHE_HOME=/private/tmp/float-cache cargo clippy -p float-ml-worker --all-targets -- -D warnings` PASS
- `CARGO_HOME=/private/tmp/cargo-home RUSTUP_HOME=/Users/maluyuu/.rustup TMPDIR=/private/tmp HOME=/private/tmp/float-home XDG_CACHE_HOME=/private/tmp/float-cache cargo build --workspace` PASS
- `CARGO_HOME=/private/tmp/cargo-home RUSTUP_HOME=/Users/maluyuu/.rustup TMPDIR=/private/tmp HOME=/private/tmp/float-home XDG_CACHE_HOME=/private/tmp/float-cache cargo test --workspace` PASS
- `CARGO_HOME=/private/tmp/cargo-home RUSTUP_HOME=/Users/maluyuu/.rustup TMPDIR=/private/tmp HOME=/private/tmp/float-home XDG_CACHE_HOME=/private/tmp/float-cache cargo clippy --workspace --all-targets -- -D warnings` PASS
- `CARGO_HOME=/private/tmp/cargo-home RUSTUP_HOME=/Users/maluyuu/.rustup TMPDIR=/private/tmp HOME=/private/tmp/float-home XDG_CACHE_HOME=/private/tmp/float-cache cargo fmt --all --check` PASS

## 既知の限界・未達

- 実 CLAP 音声埋め込みモデルは未統合。モデル path/id/version を差し替え可能にしたところまで。
- `proxy_hash` は呼び出し側が与える前提。0029 で Tool API / AnalysisKind と接続する際に、proxy 生成側の hash と接続する。
- CoreML が ORT で available でも、個別モデルが CoreML 非対応なら CPU に fallback する。capability の選択 EP と個別 job の実 EP は分かれ得るため、job response に実 `ep_id` を含めている。
- ORT の初回バイナリ取得/cache は環境依存。検証では Cargo/ORT cache を `/private/tmp` 側へ逃がした。

## 0029 引き継ぎ

- 実 CLAP モデル統合とモデル配布/設定。
- `AnalysisKind::Embedding` と Tool API への露出。
- desktop UI からの非同期 embedding job 起動と結果表示。
- 類似/分散/意図ベクトルなど意味層の product-facing 利用。
- proxy 生成側の content hash を `EmbeddingInput.proxy_hash` へ接続。
