# Sandbox worker wait and wake fan-out (0.3.0)

The child audio loop sleeps in an OS wait between published blocks. After
publishing `input_sequence`, the host stores process-local pending flags.
One end-of-callback flush kicks a lazily started fan-out thread. The thread
rings each pending child's shared doorbell and wakes its advertised waiter.
The callback makes **at most one process-local wake**, independent of child
count; publication makes none. Resource setup happens outside RT publication.

## Mapping and startup agreement

The legacy 64-byte header and all existing audio/record offsets stay unchanged.
A dedicated 64-byte region follows the audio pool:

| Offset (bytes from mapping base) | Field |
| --- | --- |
| 4,688,384 | AtomicU32 doorbell generation |
| 4,688,388 | AtomicU32 waiter flag |
| 4,688,392 | AtomicU64 prepared sample-rate f64 bits |
| 4,688,400 | AtomicU32 prepared maximum block frames |
| 4,688,448 | End of mapping |

The doorbell region starts on a 64-byte boundary. Its manifest entry is
`audio_doorbell`, with zero slot stride because it is a per-child control
region rather than a ring. Manifest validation supports non-ring control
regions after the first envelope while preserving bounds, alignment,
non-overlap, unique names and exact host/helper manifest equality.

The startup request and READY handshake include the region and full mapping
length. Opening the shared file also checks the exact file length before
mapping it. Host and helper binaries must be deployed together; older mapping
lengths and mismatched manifests fail before audio access.

## Wait protocol

Host, after writing the block and releasing its slot:

1. Store `input_sequence` with Release ordering.
2. Store its target's pending flag and the process work flag with Release ordering.
3. After all graph chunks and workers, call `flush_audio_wakes()` once. It
   swaps the work flag to false and notifies the service when work was published.

`RtProcessor::process` owns that physical callback boundary. The IPC benchmark
uses the same boundary, including its cost in host callback timing. A fast
consumer can rearm a coalescing bit between child publications; placing the
kick at this boundary, rather than in `write_input`, establishes the O(1) bound.

Fan-out thread, once per pass:

1. Acquire-swap each pending flag to false before servicing it.
2. Increment that child's doorbell with SeqCst ordering.
3. Swap its waiter flag to zero with SeqCst ordering.
4. Invoke the OS wake only when the swap returned one.

Acquiring pending carries the input publication into the existing shared-bell
protocol. A publication after a target was scanned leaves pending set for the
next pass. Multiple publications before a pass coalesce. The child keeps its
3 ms timeout as a scheduler/command-polling backstop.

Child, after finding no new input:

1. Snapshot the doorbell with SeqCst ordering.
2. Advertise the waiter with a SeqCst store.
3. Recheck `input_sequence` with Acquire ordering; clear the waiter and return
   if new input is already visible.
4. Compare-and-wait on the snapshot for at most 3 ms, then clear the waiter.

The total order of doorbell operations and waiter advertisement covers both
sides of the enrollment race. A publication before advertisement is visible
in the sequence recheck or changes the expected doorbell. A later publication
either prevents kernel enrollment through the value comparison or wakes the
already enrolled waiter. The Windows event retains a signal delivered in the
final comparison/wait gap. Spurious wakes simply return to the outer loop.

Commands use the existing channel without an extra doorbell notification.
The 3 ms timeout bounds the added idle command latency and lets the outer loop
continue checking health, heartbeat and ParentWatch. ParentWatch retains its
existing 250 ms parent-check cadence. Output-slot contention and control
barriers use the same bounded wait rather than restarting a busy spin.

## Platform adapters

- **macOS 14.4+:** runtime-resolve the public
  `os_sync_wait_on_address_with_timeout` and `os_sync_wake_by_address_any` APIs.
  Both use the shared-address flag, word size 4, and the Mach absolute-time
  clock (SDK value 32). The application retains its macOS 11 deployment target.
  If either symbol is absent, the child uses the existing IdleBackoff.
- **Linux:** `FUTEX_WAIT` / `FUTEX_WAKE` with a relative timeout and no
  `FUTEX_PRIVATE_FLAG`, because the word is shared across processes.
- **Windows:** the host creates a named auto-reset event; the child opens it.
  Its per-child name is derived from the unique shared-memory path identity
  and passed in `FLOAT_SANDBOX_WAKE_EVENT`. The child validates that identity.
  `SetEvent` and bounded `WaitForSingleObject` provide cross-process wakeups.
  Event handles are owned by the transport and closed at drop. Existing
  windows-sys features already cover these APIs.
- Other platforms retain IdleBackoff.

## macOS worker policy

Each AU, VST3 and deterministic tenant worker requests the existing Mach
thread time-constraint adapter once at worker entry and retains its guard for
its lifetime. The host writes the validated preparation rate and maximum
block size before launching the helper. Period = frames / sample rate,
clamped to 100 us–50 ms. Computation = max(period / 8, 50 us), constraint =
period, preemptible = true. Reserving one eighth rather than half a callback
avoids claiming an excessive aggregate budget across many children.

A failed request leaves the worker under standard scheduling. A successful
setter with failed readback drops the guard to restore standard policy.
Windows retains its existing MMCSS Pro Audio request. Audio Workgroup
membership remains a separate follow-up.

## Host callback regression and fan-out

The original A implementation issued up to N wake syscalls for N children in
one callback. It reduced child system CPU but raised the host's p50/p99.
A short release probe on Mac Studio M4 Max used 64 gain children, 48 kHz,
256-frame buffers and three interleaved 4 s repeats. Times below are nanoseconds;
each triplet is followed by its median.

| Wake | Child Mach policy B | Host p50 (raw; median) | Host p99 (raw; median) |
| --- | --- | --- | --- |
| on | on | 391500 / 385708 / 399541; **391500** | 527209 / 541291 / 546416; **541291** |
| off | on | 234917 / 210792 / 219917; **219917** | 350959 / 332667 / 322417; **332667** |
| on | off | 389750 / 356625 / 369875; **369875** | 542084 / 497208 / 516166; **516166** |
| off | off | 232458 / 220791 / 216334; **220791** | 343416 / 324084 / 312709; **324084** |

With B retained, removing wakes saves 171583 ns p50 and 208624 ns p99 per
callback. Removing B alone saves 21625 ns / 25125 ns. These comparisons include
scheduler/cache effects, rather than measuring isolated syscall instruction
cost. B is retained: wake dispatch is the larger component. The corresponding
128-frame skip-wake probe stalled because its 2.67 ms period is shorter than
the 3 ms backstop; its deceptively cheap stalled timings are excluded.
All four 256-frame variants continued publishing and producing audio.

The selected service uses the public `os_sync` API with process-private flag 0
on macOS. A pending latch is cleared before scanning and checked again after
waiter enrollment, so a notification behind the scan forces another pass.
Windows and Linux use the pinned Rust 1.97 parker: process-private
WaitOnAddress/WakeByAddressSingle and futex respectively. Notification performs
bounded atomics and at most one wake, with no allocation or user mutex; all
resources and handles are initialized off RT.

A 50 us bounded-wait backstop supports callers without a callback boundary.
Windows parker timeout rounding can extend that backstop to 1 ms; normal
callbacks use the explicit kick. Children retain their 3 ms waits and policy B.

The service requests UserInteractive QoS on macOS and MMCSS Pro Audio on
Windows. A QoS-only periodic trial recorded 11 underruns in one 128/32 window.
A periodic service with a Mach reservation also missed the 128/32 timing
bound: host p99 was 139917 ns versus 112333 ns for 0.2.0. The explicit boundary
avoids both timer-only dispatch and a competing Mach real-time service.
A macOS dispatch-semaphore kick also failed the short 128/32 probe (host p99
260542 ns versus 120959 ns for 0.2.0); the private-address kick measured
117792 ns versus 115792 ns. The semaphore trial included stalled IPC and is
retained as rejected evidence, not acceptance. Trial data remains under
`target/fanout-evidence/accept-*`, `queue-final/`, `batch-pilot/` and
`private-pilot/`; final evidence is separate.

Registration uses the workspace's existing `rtrb`: a bounded 1024-entry SPSC
queue feeds a worker-owned, preallocated weak table. Only non-RT setup locks
the producer and service initialization; neither host lookup nor service scans
lock that table. Each upgraded target retains its mapping and OS primitive
through the wake. Full capacity fails setup. A process-lifetime `OnceLock`
lets RT borrow the initialized thread handle without Arc cloning/reclamation.
The first real transport starts the thread off RT. With no targets, macOS
uses a 3 ms idle wait and other platforms park; registration wakes it off RT. It is detached, so process exit
never waits for a join. Private test registries also exercise explicit shutdown.
Local-only fixtures and the pre-14.4 macOS fallback retain their prior behavior.

The optional Unix `wake-latency-probe` feature timestamps input publication and
the child's first observation using the shared monotonic clock. The benchmark
collects preallocated samples outside the host callback's timing span. Normal
builds contain neither timestamps nor probe clock reads.

## Verification

Rust 1.97.0; Cargo runs under `taskpolicy -b`, `CARGO_BUILD_JOBS=3` and the
worktree's own `CARGO_TARGET_DIR`. Sandbox tests use its built debug host.

| Command | Exit / result |
| --- | --- |
| `cargo test -p float-plugin-sandbox --no-fail-fast` | 101; only the AppKit timer fixture fails under background QoS |
| `cargo test -p float-engine --lib sandbox` | 0; 8 tests |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 |
| `cargo fmt --all -- --check` | 0 |
| `cargo check --target x86_64-pc-windows-gnu -p float-plugin-sandbox --all-targets` | 0 |
| `cargo clippy --target x86_64-pc-windows-gnu -p float-plugin-sandbox --all-targets -- -D warnings` | 0 |
| `cargo check --target aarch64-unknown-linux-gnu -p float-plugin-sandbox --all-targets` | 0; Zig 0.17.1 supplies the Linux C++ compiler |
| `cargo +nightly-2026-06-11 miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 0; 1 test |
| Sandbox all-target clippy with `--features wake-latency-probe -- -D warnings` | 0 |

All nine new macOS ordering/coalescing, registration/capacity and lifecycle
tests pass, alongside the existing sandbox tests. The failing AppKit fixture
has byte-identical native/test sources at d56a1b30. Independently compiled
baseline and candidate fixtures both fail under background QoS and both pass
in foreground, in both presentation modes. The package gate remains recorded
as exit 101. Logs and source-bound command receipts are in
`target/fanout-evidence/private-gates/results.json`; native comparisons are
`appkit-baseline-comparison.json` and `appkit-foreground-comparison.json` in
that evidence root.

## Remaining platform checks

GNU Windows and AArch64 Linux compile checks pass; runtime qualification stays
with their respective machines. Windows acceptance must cover MMCSS handoff,
process-local kick latency, fallback timer rounding and event-handle lifetime
under load. macOS pre-14.4 fallback, Audio Workgroup integration and real-project
end-to-end callback qualification remain separate from synthetic IPC timing.
