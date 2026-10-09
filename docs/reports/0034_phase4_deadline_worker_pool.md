# タスク0034: Phase 4 deadline-aware worker pool

ステータス: 完了。`float-engine` に、明示的に opt-in する deadline-aware な静的トラックの worker pool を追加した。既存の逐次経路は既定のまま維持する。

## 受け入れマトリクス

| 条件 | 結果 | テスト / 確認 |
| --- | --- | --- |
| 並列レンダの出力が逐次と bit-exact で一致する | 合格 | `worker_pool_parallel_render_is_bit_exact_with_sequential_for_1_to_n_workers` |
| deadline を過ぎた場合は前回完了バッファへフォールバックし、xrun を加算する | 合格 | `worker_pool_deadline_miss_falls_back_to_previous_complete_buffer_and_counts_xrun` |
| 割り当て検査（allocation-gated）の違反が0 | 合格 | 既存の allocation-gated 群 + `worker_pool_callback_path_is_allocation_free` |
| graph swap のストレステストを維持する | 合格 | 既存の `graph_swap_stress_remains_allocation_free_on_rt_thread` + `worker_pool_graph_swap_stress_remains_allocation_free_on_rt_thread` |
| 1〜N ワーカーで成立する | 合格 | `worker_pool_parallel_render_is_bit_exact_with_sequential_for_1_to_n_workers` が workers 1〜4 を検証 |
| `cargo build/test/clippy/fmt --workspace` | 合格 | `TMPDIR=/private/tmp` を使用 |
| 変更範囲の制限 | 合格 | 変更は `crates/float-engine` と本報告書に限る |

## 追加・変更ファイル

- `crates/float-engine/src/worker_pool.rs`
- `crates/float-engine/src/runtime.rs`
- `crates/float-engine/src/service.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/lib.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `docs/reports/0034_phase4_deadline_worker_pool.md`

## RT の不変条件の担保方法

- worker pool は `take_rt_processor_with_worker_pool(WorkerPoolConfig)` で明示的に opt-in する。既存の `take_rt_processor()` は逐次経路のままである。
- worker のスレッドは processor の作成時に生成し、コールバックの中では生成しない。
- ジョブの公開は、atomic な generation（`publish_seq`）と、固定の descriptor の atomic（`graph_generation`、`timeline_start`、`frames`、`tracks`）で行う。
- scratch と前回完了バッファは、構築時に `Vec<AtomicU32>` として事前に確保する。コールバックの中では、割り当て、ロック、ファイル I/O を行わない。
- worker の完了は、worker ごとの done sequence と completion counter で判定する。deadline に間に合わない場合、または前回のジョブが処理中の場合、RT スレッドは事前に確保した前回のバッファをコピーし、`xrun_count` を加算する。
- 並列化の対象は、`send` がなく、全トラックが Audio で、ホストされた CLAP やサンドボックスのプラグインがなく、block event の待ちもない、静的で独立したトラックに限る。対象外のブロックは、既存の逐次 `render_block` にフォールバックする。
- 最終のミックスは、frame ごとに track index の昇順で scratch を加算する。逐次版と同じ加算順を保つ。
- `unsafe` は追加していない。

## 既知の限界

- Phase 4 の初期実装では、send、bus、ホストされた CLAP、サンドボックスのプラグイン、block event が絡むブロックは並列化せず、逐次にフォールバックする。決定性と既存の sample-accurate なイベント処理を優先した境界である。
- worker は publish sequence を監視し、待機中は spin / yield する。実機での RT 優先度、CPU アフィニティ、電源状態を含む承認（sign-off）は別途必要である。
- NullBackend の合成タイミングは実行ごとにばらつくため、本タスクでは性能の改善を主張しない。性能評価と実機での xrun の承認は、ハードウェア検証に委ねる。

## 検証結果

- `TMPDIR=/private/tmp cargo fmt --all -- --check`：合格
- `TMPDIR=/private/tmp cargo build --workspace`：合格
- `TMPDIR=/private/tmp cargo test --workspace`：合格
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`：合格
- `TMPDIR=/private/tmp cargo test -p float-engine`：合格
- `TMPDIR=/private/tmp cargo clippy -p float-engine --all-targets -- -D warnings`：合格
