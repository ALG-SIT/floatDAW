# Sandbox worker wait and scheduling (0.3.0 A+B)

The child audio loop sleeps in an OS wait between published blocks. The host
rings a shared doorbell after publishing `input_sequence`, and invokes the OS
wake only when the child has advertised a waiter. The audio callback performs
two fixed atomic RMW operations and at most one non-blocking wake syscall per
published block. All symbol lookup, event creation, naming and handle opening
happen during transport setup.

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
2. Increment the doorbell with SeqCst ordering.
3. Swap the waiter flag to zero with SeqCst ordering.
4. Invoke the OS wake only when the swap returned one.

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

## Verification

All Cargo commands use the worktree's own `target` directory and four build
jobs, invoked through `zsh -lic`.

| Command | Exit / result |
| --- | --- |
| `cargo build -p float-plugin-sandbox --bin float-plugin-host` | 0 |
| `FLOAT_PLUGIN_HOST=.../target/debug/float-plugin-host cargo test -p float-plugin-sandbox` | 0; includes real gain-child, system AU, state, orphan and crash round-trips |
| `cargo clippy -p float-plugin-sandbox --all-targets -- -D warnings` | 0 |
| `cargo fmt -p float-plugin-sandbox -- --check` | 0 |
| `cargo build -p float-self-clap` | 0; supplies the engine test fixture |
| `cargo test -p float-engine --lib sandbox` | 0; 8 tests |
| `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 0; 1 test |
| `cargo check --target x86_64-pc-windows-gnu -p float-plugin-sandbox --lib` | 0 |
| `cargo check --target x86_64-pc-windows-gnu -p float-plugin-sandbox --all-targets` | 0 |
| `cargo clippy --target x86_64-pc-windows-gnu -p float-plugin-sandbox --all-targets -- -D warnings` | 0 |

Focused tests cover idle blocking, publication at each enrollment boundary,
sequence recheck/disarm, skipped wakes without a waiter, bounded return to
health/parent checks, mapping/handshake rejection, prepared period derivation,
and real Mach policy application/restoration. The idle-blocking and policy
application regressions both failed against the original behavior before the
implementation changes. The new control region initially exposed an existing
manifest rule that allowed zero stride only for the first region; the manifest
validator now accepts non-ring control regions throughout the mapping.
The first engine subset attempt failed because the self-CLAP fixture was absent;
building the fixture and rerunning passed.

### Local CPU sanity check

Command: `FLOAT_PLUGIN_HOST=.../target/debug/float-plugin-host cargo run -p
float-plugin-sandbox --example wait_cpu_sanity`. Both builds use the debug
profile, 32 deterministic gain children, 256-frame blocks, 48 kHz, and 10 s
of paced submissions. `getrusage(RUSAGE_CHILDREN)` measures cumulative CPU
through child teardown; it includes startup and DSP, and excludes the parent.
The base code is commit `909d81bb916dad6d414841352cb4e8262c8482af`.

| Metric | Before | After |
| --- | ---: | ---: |
| Submitted blocks per child | 1,872 | 1,875 |
| Paced wall time (s) | 10.005450375 | 10.006170458 |
| Children user CPU (s) | 1.211456 | 1.036926 |
| Children system CPU (s) | 3.064207 | 1.395496 |
| Voluntary context switches | 32 | 37 |
| Involuntary context switches | 476,377 | 170,815 |

This short synthetic run shows lower system CPU and fewer involuntary context
switches. The dedicated performance suite and the Perihelion project cover
production DSP loads, callback deadlines and underrun acceptance.

## Remaining platform checks

The installed Windows target is GNU; MSVC is not installed. Real Windows tests
must cover event access permissions, namespace/identity, handle lifetime,
latched-signal behavior and timer granularity under load. Linux futex runtime
and pre-14.4 macOS fallback also require their respective machines. Native
Windows compilation/runtime, Audio Workgroup integration and production
underrun measurement remain coordinator follow-ups.
