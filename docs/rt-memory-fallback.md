# RT Memory Fallback: RetiredGraphQueue + Epoch Reclamation

- Status: Design sketch
- Date: 2026-06-11
- Scope: `basedrop` adoption gate failure or later replacement

## Purpose

This document defines the fallback boundary if `basedrop` cannot remain the RT memory
management mechanism. It is not approval to implement the fallback. Switching requires a
separate decision after reproducing the failing adoption criterion.

The design assumes one RT graph reader and one Service-side graph publisher. Supporting
multiple RT readers or multiple concurrent publishers requires a new proof and is outside
this sketch.

## Data Structures

```rust
struct PublishedGraph {
    graph: CompiledGraph,
    processor_ids: Box<[InstanceId]>,
}

struct RtGraphExchange {
    current: AtomicPtr<PublishedGraph>,
    rt_epoch: AtomicU64,
}

struct RetiredGraph {
    graph: NonNull<PublishedGraph>,
    retire_epoch: u64,
    retired_at: Instant,
    retired_swap: u64,
}

struct RetiredGraphQueue {
    // Service thread only; it is not an RT message queue.
    pending: VecDeque<RetiredGraph>,
}

struct RuntimePluginEntry {
    control: PluginControlSide,
    processor: Option<Box<RtPluginProcessor>>,
    published_graph_refs: usize,
    removal_requested: bool,
}
```

`CompiledNode::Plugin` stores a direct `NonNull<RtPluginProcessor>`. The Service registry
owns each processor allocation. `processor_ids` is the Service-side ownership ledger for
the raw pointers embedded in a graph; the RT thread never performs a registry lookup.

The queue is deliberately not used for FIFO event or recording-data transfer. Those paths
remain preallocated SPSC ring buffers such as `rtrb`.

## Publish and Reclaim Protocol

The RT epoch is even while quiescent and odd while a callback is using graph pointers.

```text
RT callback:
1. rt_epoch += 1 (Release): enter an odd, active epoch.
2. Load current graph (Acquire).
3. Process the fixed block. Graph and processor pointers may not escape the callback.
4. rt_epoch += 1 (Release): enter the next even, quiescent epoch.

Service publish:
1. Build PublishedGraph and increment every referenced processor's graph refcount.
2. Atomically swap current to the new graph (AcqRel).
3. Read rt_epoch (Acquire) and enqueue the old graph with that observed epoch.
4. Never free the old graph or its processors in the publish operation.
```

A retired graph becomes reclaimable only after a grace period:

- If `retire_epoch` is odd, observe a later even epoch.
- If `retire_epoch` is even, observe an even epoch at least two increments later.

The second rule covers an RT callback that starts between the Service's epoch observation
and pointer swap visibility. Epoch wraparound must use wrapping comparison or be treated as
a shutdown/restart boundary; direct integer `>=` comparison is not sufficient.

The Service thread calls `collect_quiescent()` from its regular maintenance loop and after
RT shutdown. For each reclaimable entry it:

1. Reconstructs and drops the `Box<PublishedGraph>` on the Service thread.
2. Decrements `published_graph_refs` for its processor IDs.
3. For an instance with `removal_requested && published_graph_refs == 0`, drops the RT
   processor on the Service thread.
4. Only after processor drop completes, calls `control.deactivate()` and drops control.

## Reclamation Triggers

- Periodic Service maintenance, with a bounded target interval such as 1-16 graph swaps.
- Explicit collection after a graph swap burst.
- Mandatory drain after the RT thread has joined during engine shutdown.
- Backpressure when pending retired graph bytes exceed a configured non-RT threshold.

Backpressure may delay new Service-side graph publication, but it must never block or make
the RT callback collect memory.

## RT Invariants

- No allocation, deallocation, lock, syscall, registry lookup, or queue growth.
- Exactly one active callback may dereference the published graph.
- Graph and processor pointers do not escape the callback epoch.
- RT never constructs or drops `Box`, `Vec`, `Arc`, or a Service ownership token.
- The current graph pointer is non-null while RT is running.
- Processor removal cannot deactivate control until every graph that referenced the
  processor has passed a grace period and been reclaimed.

The fallback necessarily contains localized `unsafe` for `AtomicPtr` dereference,
`NonNull<RtPluginProcessor>` dereference, and `Box::from_raw` during Service reclamation.
Those operations belong in one small module with Miri tests and explicit safety comments.

## API Differences from `basedrop`

| `basedrop` PoC | Epoch fallback |
| --- | --- |
| `Shared<CompiledGraph>` | Service-owned `Box<PublishedGraph>` plus raw published pointer |
| `Shared<RtPluginProcessor>` in each node | `NonNull<RtPluginProcessor>` plus Service refcount ledger |
| `SharedCell::get()` | `RtGraphGuard::enter()` / guard drop advances the epoch |
| `SharedCell::replace()` | `publish(Box<PublishedGraph>)` enqueues the old raw pointer |
| `Collector::collect()` | `RetiredGraphQueue::collect_quiescent(rt_epoch)` |
| Lifetime safety mostly supplied by crate | Lifetime proof and unsafe boundary owned by Float DAW |

Unlike `Shared`, processor sharing across graph versions is not automatic. The graph
compiler must deduplicate `processor_ids`, increment references before publication, and
decrement them exactly once when the retired graph is reclaimed.

## Migration Cost from the PoC

Estimated PoC migration: 2-4 engineering days and roughly 300-500 lines for the exchange,
epoch guard, retire queue, ownership ledger, and tests. Another 2-3 days should be reserved
for Miri, stress, allocation-hook, shutdown, epoch-wrap, and intentionally stalled-RT
tests. Product hardening would require additional review beyond this PoC estimate.

The graph traversal and lifecycle audit can be reused. The `SharedCell` exchange,
`Shared`-based node fields, Collector calls, and retire-plan completion checks must be
replaced. Risk is materially higher than the line count suggests because Float DAW would
own the raw-pointer safety proof and future concurrency changes could invalidate it.

## Re-evaluation Signals

Reconsider this fallback if any of the following occurs:

- `basedrop` fails stress, allocation, Miri, sanitizer, or target-platform testing.
- A Rust release exposes undefined behavior or unsupported memory-order assumptions.
- Dependency maintenance stops while unresolved soundness or portability issues remain.
- Float DAW needs multiple simultaneous RT readers, overlapping callbacks, or graph
  pointers that outlive one callback.
- Collector latency or queue growth becomes operationally unbounded.

