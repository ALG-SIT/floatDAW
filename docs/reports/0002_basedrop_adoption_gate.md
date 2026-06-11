# basedrop Adoption Gate PoC Report

- Date: 2026-06-11
- Scope: Float DAW Phase 0 RT memory adoption gate
- Result: **合格**
- Platform: Apple Silicon (`arm64`), macOS 27.0 build 26A5353q
- Stable toolchain: Rust/Cargo 1.90.0
- Miri toolchain: Rust 1.98.0-nightly (2026-06-10), Miri 0.1.0

## Gate Result

| Criterion | Result | Evidence |
| --- | --- | --- |
| 1. Graph swap stress 10,000回 | 合格 | RT処理継続中に全10,000 generationを観測。10,001 processorを生成し、Collector後に10,001 Dropを確認。crash、leak、順序assert違反なし |
| 2. RT loop alloc/deallocゼロ | 合格 | `assert_no_alloc`のthread-local guardで`SharedCell::get`、graph処理、`Shared` drop、計測記録を包含。debug/releaseとも違反0 |
| 3. Miri検査 | 合格 | `SharedCell`/`Shared`と2スレッドswapを含む32回縮小テストが完走。Miri errorなし |
| 4. 用途限定 | 合格 | `SharedCell`はcurrent graphの「RT read / Service replace」1箇所のみ。FIFO転送はPoCに存在せず、`rtrb`も不要なため追加していない |

採用ゲートは合格と判定する。現時点でepoch fallbackへ移行する根拠はない。

## PoC Structure

PoCは製品APIに含めず、`crates/float-engine/tests/`のintegration testとして実装した。

- 固定128 sampleのスタックバッファを処理する専用擬似RTスレッド
- `Vec<CompiledNode>`内のPlugin nodeが`Shared<RtPluginProcessor>`を直接保持
- Serviceスレッドだけがgraph/processorを構築し`SharedCell::replace`を実行
- 各generationをRTが処理してlocal `Shared`をdropした後にServiceがretireを開始
- `RetirePlan`が旧graph、旧processor参照、controlを追跡
- Collectorによるgraph/processor Drop marker確認後だけcontrolをdeactivate/drop
- Graph/processor/controlのDrop threadがService threadであることもassert

通常CIは256 swapを実行する。10,000回版はignored testとして明示実行し、Miri
jobは32 swapだけを実行する。

## Measurements

### Full gate, release

```text
swaps:                         10,000
processors created/dropped:   10,001 / 10,001
total elapsed:                12.621 ms
RT changed-block duration:    median 250 ns / p99 500 ns / max 12,416 ns
Collector delay (swap count): median 7 / p99 15 / max 15
Collector delay (time):       median 8 us / p99 30 us / max 54 us
allocation violations:        0
```

### Full gate, debug

```text
swaps:                         10,000
processors created/dropped:   10,001 / 10,001
total elapsed:                61.837 ms
RT changed-block duration:    median 2,583 ns / p99 3,583 ns / max 16,375 ns
Collector delay (swap count): median 7 / p99 15 / max 15
Collector delay (time):       median 46 us / p99 116 us / max 154 us
allocation violations:        0
```

RT duration measures one loop in which a new graph generation was observed. It includes
`SharedCell::get`, 128-sample dummy graph traversal, and RT-side `Shared` release.
Collector is intentionally invoked every 16 swaps, so measured delay is bounded by 15 swaps
in this PoC. Values are reference measurements from an unpinned test thread, not an audio
deadline guarantee.

## Miri Result

Command:

```text
cargo +nightly miri test -p float-engine --test basedrop_adoption_gate \
  shared_cell_miri_smoke -- --exact --nocapture
```

Tested range:

- 32 Service-side graph replacements
- Concurrent RT-side `SharedCell::get`
- RT-side `Shared` clone/drop
- Collector reclamation
- Graph/processor/control retire ordering
- Collector `try_cleanup`

Relevant original output:

```text
running 1 test
test shared_cell_miri_smoke ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out
```

No Miri diagnostic or error text was emitted. The run took approximately 11.45 seconds.
The allocation hook is disabled under `cfg(miri)` because criterion 2 is independently
tested with the real global allocator; Miri still executes all basedrop concurrency and
retire paths.

## Unsafe Inventory

First-party PoC code contains **no `unsafe` block or `unsafe impl`**.
`float-engine/src/lib.rs` continues to use `#![forbid(unsafe_code)]`.

Unsafe used transitively by the two gate dependencies:

| Location | Reason |
| --- | --- |
| `basedrop` 0.1.3 internals | Raw collector nodes, atomic pointer publication, deferred `Box::from_raw`, and `Send`/`Sync` implementations for its handles and shared pointers |
| `assert_no_alloc` 1.1.2 internals | Implements `GlobalAlloc` and delegates raw allocation/deallocation to `System` |

The PoC only registers `assert_no_alloc::AllocDisabler` as the integration-test global
allocator; it does not implement a custom allocator locally.

## Dependencies

Added to `crates/float-engine` as dev-dependencies only:

```toml
basedrop = "=0.1.3"
assert_no_alloc = {
    version = "1.1.2",
    default-features = false,
    features = ["warn_debug", "warn_release"],
}
```

`Cargo.lock` records `basedrop` 0.1.3 and `assert_no_alloc` 1.1.2. No runtime/product
dependency was added to `float-engine`, and `float-core` was not modified.

## Fallback Recommendation

Recommendation: **移行しない。設計を待機状態で保持する。**

`docs/rt-memory-fallback.md` contains the required `RetiredGraphQueue + epoch`
alternative. Migration is estimated at 2-4 engineering days for the PoC plus 2-3 days
for safety validation, with higher long-term risk because Float DAW would own raw pointer
and epoch correctness.

Re-evaluate basedrop if:

- stress、allocation、Miri、sanitizer、または対象platformテストが失敗する
- Rust更新でbasedropのmemory orderingまたはpointer modelに問題が出る
- 未解決のsoundness/portability issueがある状態で依存保守が止まる
- 複数RT reader、overlapping callback、callback外へgraph参照を持ち出す要件が出る
- Collector queue growthまたはreclaim latencyが実運用で無制限になる

## Commands and Output Summary

```text
cargo test -p float-engine --test basedrop_adoption_gate \
  graph_swap_stress_ci -- --exact --nocapture
  256 passed; allocation violations 0

cargo test -p float-engine --test basedrop_adoption_gate \
  graph_swap_stress_full_10000 -- --ignored --exact --nocapture
  debug: 10,000 passed in 61.837 ms; allocation violations 0

cargo test --release -p float-engine --test basedrop_adoption_gate \
  graph_swap_stress_full_10000 -- --ignored --exact --nocapture
  release: 10,000 passed in 12.621 ms; allocation violations 0

cargo +nightly miri test -p float-engine --test basedrop_adoption_gate \
  shared_cell_miri_smoke -- --exact --nocapture
  1 passed; no Miri diagnostics

cargo test --workspace --locked
  workspace passed; float-engine gate tests 2 passed, full test 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  completed with 0 warnings
```

The GitHub Actions workflow runs stable format/Clippy/workspace tests and a separate
nightly Miri job for `shared_cell_miri_smoke`.
