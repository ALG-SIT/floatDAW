# タスク0034: Phase 4 deadline-aware worker pool

ステータス: 実装完了。`float-engine` に opt-in の deadline-aware static-track worker pool を追加し、既存逐次経路は既定のまま維持。

## 受け入れマトリクス

| 条件 | 結果 | テスト / 確認 |
| --- | --- | --- |
| 並列レンダ出力が逐次と bit-exact | PASS | `worker_pool_parallel_render_is_bit_exact_with_sequential_for_1_to_n_workers` |
| deadline miss で前回完了バッファ fallback、xrun 加算 | PASS | `worker_pool_deadline_miss_falls_back_to_previous_complete_buffer_and_counts_xrun` |
| allocation-gated 違反0 | PASS | 既存 allocation-gated 群 + `worker_pool_callback_path_is_allocation_free` |
| graph swap stress 維持 | PASS | 既存 `graph_swap_stress_remains_allocation_free_on_rt_thread` + `worker_pool_graph_swap_stress_remains_allocation_free_on_rt_thread` |
| 1..N worker で成立 | PASS | `worker_pool_parallel_render_is_bit_exact_with_sequential_for_1_to_n_workers` が workers 1..4 を検証 |
| `cargo build/test/clippy/fmt --workspace` | PASS | `TMPDIR=/private/tmp` を使用 |
| 変更範囲 | PASS | `crates/float-engine` と本報告書のみ。未追跡 task docs は既存の作業外ファイル |

## 追加 / 変更ファイル

- `crates/float-engine/src/worker_pool.rs`
- `crates/float-engine/src/runtime.rs`
- `crates/float-engine/src/service.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/lib.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `docs/reports/0034_phase4_deadline_worker_pool.md`

## RT 不変の担保方法

- Worker pool は `take_rt_processor_with_worker_pool(WorkerPoolConfig)` で明示 opt-in。既存 `take_rt_processor()` は逐次経路のまま。
- Worker thread は processor 作成時に spawn し、callback 内では spawn しない。
- Job publish は atomic generation (`publish_seq`) と固定 descriptor atomics (`graph_generation`, `timeline_start`, `frames`, `tracks`) で行う。
- Scratch と前回完了バッファは構築時に `Vec<AtomicU32>` として preallocate。callback 内では allocation / lock / file I/O を行わない。
- Worker completion は per-worker done sequence と completion counter で判定。deadline 未達または前回 job in-flight の場合、RT thread は preallocated previous buffer をコピーし `xrun_count` を加算する。
- 並列対象は `send` なし、全トラックが Audio、hosted CLAP / sandbox plugin なし、block event 待ちなしの静的独立トラックに限定。対象外ブロックは既存逐次 `render_block` に fallback する。
- 最終 mix は frame ごとに track index 昇順で scratch を加算し、逐次版と同じ加算順を維持する。
- `unsafe` は追加していない。

## 既知の限界

- Phase 4 の初期実装として、send / bus / hosted CLAP / sandbox plugin / block event が絡むブロックは並列化せず逐次 fallback する。これは決定性と既存 sample-accurate event 処理を優先した境界。
- Worker は publish sequence を監視し、idle 時に spin/yield する。実機 RT priority、CPU affinity、電源状態を含む sign-off は別途必要。
- NullBackend の合成タイミングは run-to-run でばらつくため、本タスクでは性能改善を主張しない。性能評価と xrun 実機 sign-off はハードウェア検証に委ねる。

## 検証結果

- `TMPDIR=/private/tmp cargo fmt --all -- --check`: PASS
- `TMPDIR=/private/tmp cargo build --workspace`: PASS
- `TMPDIR=/private/tmp cargo test --workspace`: PASS
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `TMPDIR=/private/tmp cargo test -p float-engine`: PASS
- `TMPDIR=/private/tmp cargo clippy -p float-engine --all-targets -- -D warnings`: PASS
