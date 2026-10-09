# タスク0026 Phase 4 ml-worker の骨格と隔離プロセス管理

ステータス: 部分達成

中核の3点の状態:

- 独立した子プロセスの supervisor: 達成。`float-ml` が遅延起動、ハンドシェイク、死活確認（heartbeat）、SIGTERM → timeout → kill による終了、クラッシュ検出、再起動の待ち時間（backoff）と最大起動回数後の恒久的な縮退を持つ。
- 非RTのIPC: 達成。長さのプレフィックス付き JSON を stdio で送受信し、ハンドシェイク、何もしないジョブ（no-op）、エコーが往復する。
- RTの不変条件: 達成。`float-engine` と RT コールバックの経路は変更していない。`float-ml` は `float-engine` から参照されず、worker の出力はレンダ、golden、bit-exact の経路に混入しない。

部分達成の理由: capability の実行プロバイダ（Execution Provider、EP）の情報は静的な宣言に縮退している。`ort` / ONNX Runtime による実行時の EP 探索は本タスクでは導入していない。そのため EP の実検出は未達であり、0027 へ引き継ぐ。

## 受け入れマトリクス

| 条件 | 状態 | テスト名 or 検証コマンド |
| --- | --- | --- |
| 1. ml-worker が独立した子プロセスとして遅延起動する | 達成 | `cargo test -p float-ml`: `supervisor_is_lazy_until_first_request`; `cargo test -p float-ml-worker`: `supervisor_lazily_starts_worker_on_first_request` |
| 2. ハンドシェイクで capability を返し、ホストが保持する | 達成 | `cargo test -p float-ml-worker`: `supervisor_lazily_starts_worker_on_first_request`, `handshake_and_echo_round_trip_over_ipc` |
| 3. no-op とエコーのジョブが IPC で往復する | 達成 | `cargo test -p float-ml-worker`: `handshake_and_echo_round_trip_over_ipc` |
| 4. 正常終了（SIGTERM → timeout → kill）が動く | 達成 | `cargo test -p float-ml-worker`: `graceful_shutdown_terminates_child` |
| 5. worker がクラッシュしても panic せず、再起動または縮退する | 達成 | `cargo test -p float-ml-worker`: `crash_restarts_then_permanently_degrades_without_panic`, `delayed_worker_response_times_out_and_host_degrades` |
| 6. RT の不変条件が守られ、割り当て検査（allocation-gated）の違反が0 | 達成 | `cargo test --workspace`; 個別: `builtin_effect_callback_path_is_allocation_free`, `pdc_resolve_during_callback_path_is_allocation_free`, `pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free`, `null_backend_callback_loop_is_allocation_free`, `graph_swap_stress_remains_allocation_free_on_rt_thread`, `full_event_queue_coalesces_to_latest_set_param_without_allocating`, `block_events_reach_retained_clap_in_order_without_callback_allocations` |
| 7. worker の出力が golden、bit-exact、レンダの経路に混入しない | 達成 | 構造の確認: `float-engine` と `float-tools` の依存に `float-ml` を追加していない。`cargo test --workspace` の既存の golden / bit-exact 系テストが合格する |
| 8. 必須の検証コマンドが合格する | 達成 | `cargo build --workspace`; `cargo test --workspace`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo fmt --all --check` |
| 9. 対象外の範囲には手を入れていない | 達成 | `COMMAND_SCHEMA_VERSION` は 2 のまま。`AnalysisKind::Embedding` は追加していない。Tool API に公開していない。埋め込み推論、キャッシュ、EP の実行連鎖は実装していない |

## 検証結果

macOS の既定の一時ディレクトリには書き込めないため、Cargo の検証はすべて `TMPDIR=/private/tmp` を付けて実行した。

- `TMPDIR=/private/tmp cargo build --workspace`: 合格
- `TMPDIR=/private/tmp cargo test --workspace`: 合格
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`: 合格
- `cargo fmt --all --check`: 合格
- `TMPDIR=/private/tmp cargo test -p float-ml`: 合格、3 passed
- `TMPDIR=/private/tmp cargo test -p float-ml-worker`: 合格、5 passed

RT の割り当て検査（allocation-gated）の個別確認:

- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 builtin_effect_callback_path_is_allocation_free -- --exact`: 合格
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 pdc_resolve_during_callback_path_is_allocation_free -- --exact`: 合格
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free -- --exact`: 合格
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 null_backend_callback_loop_is_allocation_free -- --exact`: 合格
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 graph_swap_stress_remains_allocation_free_on_rt_thread -- --exact`: 合格
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 full_event_queue_coalesces_to_latest_set_param_without_allocating -- --exact`: 合格
- `TMPDIR=/private/tmp cargo test -p float-engine --test playback_phase0 block_events_reach_retained_clap_in_order_without_callback_allocations -- --exact`: 合格

## 追加・変更ファイル

- `Cargo.toml`: workspace の members に `apps/ml-worker` と `crates/float-ml` を追加。
- `Cargo.lock`: 新規の path crate `float-ml` と `float-ml-worker` を追加。
- `crates/float-ml/Cargo.toml`
- `crates/float-ml/src/lib.rs`: IPC の型、長さプレフィックス付き JSON のフレーミング、capability の型、静的な EP の宣言、非RTの supervisor。
- `apps/ml-worker/Cargo.toml`
- `apps/ml-worker/src/main.rs`: stdio の worker ループ。
- `apps/ml-worker/tests/supervisor.rs`: プロセスのライフサイクル、IPC、クラッシュ、timeout の回帰テスト。
- `docs/reports/0026_phase4_ml_worker_skeleton.md`: 本報告書。

ADR は追加していない。

## 0027 への引き継ぎ

- `ort` / ONNX Runtime を使った実行時の EP 探索。現状は `EpDetectionMode::StaticDeclaration`。
- NPU → GPU → CPU の EP フォールバックの実行連鎖。
- 実際の埋め込みモデルの推論と、埋め込みベクトルの生成。
- content-addressed な埋め込みキャッシュ。
- `AnalysisKind::Embedding` の追加、Tool API と `COMMAND_SCHEMA_VERSION` への公開。
- worker の capability を製品 API に出す場合の権限とスキーマの設計。

## 未達と既知の限界

- EP の実検出は未達である。macOS では `CoreML` と `CPU` を静的な候補として返すだけで、ONNX Runtime のプロバイダの初期化は行っていない。
- worker 内に SIGTERM 用のシグナルハンドラは持たない。host は SIGTERM を送り、timeout 後に kill する。IPC の `Shutdown` 要求はプロトコルに残しているが、supervisor の受け入れ条件は SIGTERM の経路で検証している。
- `DebugCrash` と `DebugSleep` はライフサイクル検証用の内部の IPC バリアントで、Tool API には公開していない。
