# タスク0026 Phase 4 ml-worker 骨格 + 隔離プロセス管理

ステータス: 部分達成

核 3 点の状態:

- 独立子プロセス supervisor: 達成。`float-ml` が遅延起動、handshake、heartbeat、SIGTERM→timeout→kill shutdown、クラッシュ検出、backoff/最大起動回数後の恒久不在縮退を持つ。
- 非RT IPC: 達成。長さ prefix 付き JSON over stdio で handshake / no-op / echo が往復する。
- RT 聖域不変: 達成。`float-engine` / RT callback 経路は未変更。`float-ml` は `float-engine` から参照されず、worker 出力はレンダ/golden/bit-exact 経路に混入しない。

部分達成の理由: capability の Execution Provider は静的宣言に縮退している。`ort` / ONNX Runtime による runtime EP probing は本タスクでは導入していないため、EP 実検出は未達として 0027 へ引き継ぐ。

## 受け入れマトリクス

| 条件 | 状態 | テスト名 or 検証コマンド |
| --- | --- | --- |
| 1. ml-worker が独立子プロセスとして遅延起動する | 達成 | `cargo test -p float-ml`: `supervisor_is_lazy_until_first_request`; `cargo test -p float-ml-worker`: `supervisor_lazily_starts_worker_on_first_request` |
| 2. handshake で capability を返し host が保持する | 達成 | `cargo test -p float-ml-worker`: `supervisor_lazily_starts_worker_on_first_request`, `handshake_and_echo_round_trip_over_ipc` |
| 3. no-op/echo ジョブが IPC 往復する | 達成 | `cargo test -p float-ml-worker`: `handshake_and_echo_round_trip_over_ipc` |
| 4. graceful shutdown(SIGTERM→timeout→kill)が動く | 達成 | `cargo test -p float-ml-worker`: `graceful_shutdown_terminates_child` |
| 5. worker クラッシュで panic せず再起動/縮退する | 達成 | `cargo test -p float-ml-worker`: `crash_restarts_then_permanently_degrades_without_panic`, `delayed_worker_response_times_out_and_host_degrades` |
| 6. RT 聖域不変、allocation-gated 違反0 | 達成 | `cargo test --workspace`; 個別: `builtin_effect_callback_path_is_allocation_free`, `pdc_resolve_during_callback_path_is_allocation_free`, `pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free`, `null_backend_callback_loop_is_allocation_free`, `graph_swap_stress_remains_allocation_free_on_rt_thread`, `full_event_queue_coalesces_to_latest_set_param_without_allocating`, `block_events_reach_retained_clap_in_order_without_callback_allocations` |
| 7. worker 出力が golden/bit-exact/レンダ経路に混入しない | 達成 | 構造確認: `float-engine` / `float-tools` 依存に `float-ml` を追加していない。`cargo test --workspace` の既存 golden/bit-exact 系が PASS |
| 8. 必須検証コマンド PASS | 達成 | `cargo build --workspace`; `cargo test --workspace`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo fmt --all --check` |
| 9. 対象外に手を出していない | 達成 | `COMMAND_SCHEMA_VERSION` は 2 のまま。`AnalysisKind::Embedding` 追加なし。Tool API 露出なし。埋め込み推論/キャッシュ/EP 実行連鎖なし |

## 検証結果

実行環境の sandbox で macOS default temp dir に書けなかったため、Cargo 実行は `TMPDIR=/private/tmp` を付けて検証した。

- `TMPDIR=/private/tmp cargo build --workspace`: PASS
- `TMPDIR=/private/tmp cargo test --workspace`: PASS
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `cargo fmt --all --check`: PASS
- `TMPDIR=/private/tmp cargo test -p float-ml`: PASS, 3 passed
- `TMPDIR=/private/tmp cargo test -p float-ml-worker`: PASS, 5 passed

RT allocation-gated 個別確認:

- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 builtin_effect_callback_path_is_allocation_free -- --exact`: PASS
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 pdc_resolve_during_callback_path_is_allocation_free -- --exact`: PASS
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free -- --exact`: PASS
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 null_backend_callback_loop_is_allocation_free -- --exact`: PASS
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 graph_swap_stress_remains_allocation_free_on_rt_thread -- --exact`: PASS
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 full_event_queue_coalesces_to_latest_set_param_without_allocating -- --exact`: PASS
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 block_events_reach_retained_clap_in_order_without_callback_allocations -- --exact`: PASS

## 追加/変更ファイル

- `Cargo.toml`: workspace members に `apps/ml-worker` と `crates/float-ml` を追加。
- `Cargo.lock`: 新規 path crate `float-ml` / `float-ml-worker` を追加。
- `crates/float-ml/Cargo.toml`
- `crates/float-ml/src/lib.rs`: IPC 型、length-prefixed JSON framing、capability 型、静的 EP capability、非RT supervisor。
- `apps/ml-worker/Cargo.toml`
- `apps/ml-worker/src/main.rs`: stdio worker loop。
- `apps/ml-worker/tests/supervisor.rs`: process lifecycle / IPC / crash / timeout regression tests。
- `docs/reports/0026_phase4_ml_worker_skeleton.md`: 本報告書。

ADR は追加していない。

## 0027 への引き継ぎ

- `ort` / ONNX Runtime を使った runtime EP probing。現状は `EpDetectionMode::StaticDeclaration`。
- NPU→GPU→CPU の EP フォールバック実行連鎖。
- 実際の埋め込みモデル推論と埋め込みベクトル生成。
- content-addressed 埋め込みキャッシュ。
- `AnalysisKind::Embedding` の追加、Tool API / `COMMAND_SCHEMA_VERSION` 露出。
- worker capability を製品 API へ出す場合の権限/スキーマ設計。

## 正直な未達・既知の限界

- EP 実検出は未達。macOS では `CoreML` と `CPU` を静的候補として返すだけで、ONNX Runtime provider 初期化は行っていない。
- SIGTERM 受信時の worker 内 signal handler は持たない。host は SIGTERM を送り、timeout 後に kill する。IPC 上の `Shutdown` request は protocol に残しているが、supervisor の受け入れ条件は SIGTERM path で検証している。
- `DebugCrash` / `DebugSleep` は lifecycle 検証用の内部 IPC variant で、Tool API には露出していない。
