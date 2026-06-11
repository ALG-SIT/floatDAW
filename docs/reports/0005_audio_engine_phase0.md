# Audio Engine Phase 0 Implementation Report

- Date: 2026-06-11
- Scope: `AudioBackendAdapter`, WAV import/proxy, Phase 0 playback graph, Engine Service
- Result: **Complete**
- Platform: Apple Silicon (`arm64`), macOS 27.0 build 26A5353q
- Toolchain: Rust/Cargo 1.90.0

## Result Summary

Phase 0 now has one end-to-end path:

```text
WAV
  -> float-media: decode / hash / copied original / project-rate f32 proxy
  -> AddMediaAsset Command
  -> AddTrack + AddClip Commands
  -> EngineService draft compile validation
  -> CommandBus commit
  -> SharedCell graph publish
  -> NullBackend or CpalBackend callback
  -> atomic save_project
```

The automated workspace result is 52 passed, 0 failed, 1 ignored. The ignored test is the
existing full 10,000-swap basedrop adoption gate; its CI-sized version remains enabled.
The new product-path swap test performs 500 committed edits while the RT loop continues.

First-party code added by this task contains no `unsafe` block or `unsafe impl`.

## Explicit Phase 0 Boundaries

- Proxy playback is fully memory-resident as `Arc<[f32]>`.
  mmap and read-ahead streaming are Phase 1 work.
- Peak pyramid generation is not implemented.
- WAV is the only accepted import format. The input must have a RIFF/RF64 WAVE header.
- MP3/AAC/FLAC and other compressed/import formats remain later-phase work.
- Graph topology is Audio Track only:
  `ClipPlayer -> clip gain/fades -> Track gain/balance pan -> mute/solo -> Master sum`.
- Buses, sends, plugins, PDC, recording, and export are not implemented.
- `StretchMode::Rate` and `FitMusicalLength` are rejected at graph compilation.
- The optional `original == proxy` optimization was not implemented.
  Every import writes a copied original and a separate f32 WAV proxy, including same-SR f32 WAV.

## Module Structure and Public API

### float-core

Added pure project-state support only:

- `CommandKind::AddMediaAsset`
- `AddMediaAsset { asset: MediaAsset }`
- `Command::AddMediaAsset`
- `DiffTarget::Media`
- `DiffValue::MediaAsset`
- `Project::media_asset`

The command is `Available` and `Safe`. It validates duplicate IDs and required proxy/hash
references, mutates only the immutable project draft, participates in structured diff/history,
and remains I/O-free.

### float-media

Public API:

- `MediaImportService`
- `ImportedMedia`
- `MediaBuffer`
- `MediaError`

`MediaImportService::import_wav` performs:

1. WAV header rejection before project files are created.
2. BLAKE3 over the exact source bytes.
3. Copy to `media/original/{hash}.wav`.
4. Symphonia 0.6 WAV/PCM decode to interleaved f32.
5. Rubato 0.16.2 FFT SRC when source SR differs from project SR.
6. PCM f32 WAV write to `media/proxy/{hash}-{project_sr}.wav`.
7. `MediaAsset(storage_mode = CopiedOriginal)` plus memory-resident `MediaBuffer` return.

All original/proxy file I/O is confined to `float-media`. The RT graph receives only cloned
sample `Arc` handles.

### float-engine/backend

Public backend-neutral API:

- `AudioBackendAdapter`
- `AudioOutputStream`
- `StreamRequest`
- `DeviceInfo`
- `BackendCapabilities`
- `AudioSampleFormat`
- `SupportedBufferSize`
- `CapabilitySupport`
- `BackendEvent`
- `AudioError` / `AudioErrorKind`
- `CpalBackend` / `CpalOutputStream`
- `NullBackend` / `NullOutputStream`

CPAL 0.18.1 imports are confined to `backend/cpal_backend.rs`.

`NullBackend` enumerates no hardware devices and manually drives a fixed-size callback through
caller-owned output buffers. CI and golden tests use only this backend.

### float-engine/graph

Public API:

- `PlaybackMedia`
- `GraphCompiler`
- `CompiledGraph`
- `GraphCompileError`

`GraphCompiler` resolves all clip starts with `ClipPlacement::resolve_to_sample`. Compiled clips
hold direct `Arc<[f32]>` sample references; RT performs no media registry or hash-map lookup.

Center pan uses balance semantics (`L=1, R=1`) so stereo 0 dB pass-through remains bit-exact.
Mono proxies are duplicated to stereo. For proxies with more than two channels, Phase 0 plays
the first two channels; a channel-layout/downmix policy remains unresolved.

### float-engine/runtime

Public API:

- `PlaybackRuntime`
- `RtProcessor`
- `RuntimeMetrics`
- `RuntimeShutdownError`
- `TransportControl`
- `RtEventSender`
- `BlockEvent`
- `RtEvent::SetParam`
- `RtTrackParameter::{GainDb, Pan}`

`SharedCell<CompiledGraph>` is used only for Service publish / RT read. Each retired graph has a
drop audit. `PlaybackRuntime::shutdown` requires the backend-owned `RtProcessor` to be dropped,
queues the final graph, runs the Service-owned Collector, asserts graph reclamation, then calls
`Collector::try_cleanup`.

There is no plugin control side in Phase 0. The implemented graph audit is the product-path
foundation for the v3.2 sequence:

```text
publish new graph
  -> RT releases old Shared
  -> Service Collector reclaims old graph
  -> only then retire plan completes
```

### RT Event Queue

The primary event path is a preallocated `rtrb` SPSC queue.

When it is full, SetParam events are coalesced per `(TrackId, parameter)` into a fixed set of
preallocated atomic mailboxes. Each mailbox uses a bounded seqlock read and retains only the
latest value. RT merges queue head and mailbox events by `sample_offset`.

Offset `0`, middle, final sample (`block_len - 1`), and rejection of `offset == block_len` are
tested. Queue-full last-write-wins is tested with capacity 1.

### float-engine/service

The integration layer is located in `float-engine`, because it owns graph compilation,
publication, transport/event runtime, and backend-facing RT detachment. No app shell exists yet.

Public API:

- `EngineService`
- `EngineServiceThread`
- `EngineServiceError`
- `EngineServiceThreadError`
- `service_user_context`

`EngineService::apply_batch` first obtains a Core proposal draft, compiles that draft, and only
then calls `CommandBus::commit_draft`. An unsupported graph therefore cannot become committed
project state through this Service path.

`EngineServiceThread` runs on the named `float-audio-service` thread. It exposes synchronous
request/response operations for apply, import, event enqueue, save, collection, and shutdown.
The `RtProcessor` is detached before the Service moves to that thread.

## CPAL Capability and Event Coverage

| Item | CPAL adapter result |
| --- | --- |
| sample formats | Reported from all supported output configurations |
| supported buffer sizes | Reported as distinct ranges or `Unknown` |
| default sample rate | Reported from default output configuration |
| exclusive mode | `Unknown`; CPAL has no portable pre-open query |
| shared mode | `Unknown`; CPAL has no portable pre-open query |
| realtime-priority availability | `Unknown` before open; runtime `RealtimeDenied` maps to a structured event |
| permission denial | Mapped from `cpal::ErrorKind::PermissionDenied` |
| device unavailable/busy | Mapped to structured errors/events |
| xrun/stream invalidation | Mapped to structured stream events |
| hotplug | CPAL has no portable push notification; adapter polling diffs device IDs |
| default-device change | Adapter polling compares the current default ID |

The first `poll_events` call establishes the baseline and emits no synthetic changes.

The CPAL data callback preallocates its f32 conversion buffer at stream open. If a host callback
exceeds `max_callback_frames`, that callback is silenced and
`BackendEvent::CallbackBufferTooLarge` is exposed on the control side.

ASIO is not implemented or claimed as supported. Cargo reserves:

```toml
asio = ["cpal/asio"]
```

No ASIO driver, SDK, distribution, or runtime test was performed.

## Golden Audio Results

All Exact cases compare `f32::to_bits()` sample-by-sample.

| Case | Mode | Result |
| --- | --- | --- |
| absolute placement crossing a 4-frame block boundary | Exact | pass |
| seek into the middle of a clip/source range | Exact | pass |
| multiple non-overlapping clips | Exact | pass |
| stereo track gain 0 dB, center pan | Exact | pass |
| muted track | Exact | pass |
| one soloed track suppresses another | Exact | pass |
| plugin-free offline/NullBackend render | Exact | pass |

Rubato SRC is intentionally not tested as Exact. Its import test checks target frame count,
sample rate, f32 proxy format, copied original, and BLAKE3 identity.

## RT Measurement

Fixture:

- release and debug builds
- 48 kHz, stereo output
- 128 frames/block
- 10,000 blocks
- one continuously active mono clip covering all measured blocks
- clip read, track gain/pan, mute/solo check, and master sum active
- unpinned normal test thread
- `assert_no_alloc` wraps every callback

Release result:

```text
median:                 584 ns
p99:                    750 ns
max:                 12,583 ns
allocation violations:    0
```

Debug reference:

```text
median:              12,458 ns
p99:                 17,042 ns
max:                 72,208 ns
allocation violations:    0
```

A 128-frame block at 48 kHz has a 2.667 ms period. These numbers are test-host references, not
an xrun guarantee or a substitute for platform audio tracing.

## Playback Graph Swap Stress

Product-path test:

- 500 `SetTrackParam(Pan)` edits
- every edit goes through `EngineService` draft compile, CommandBus commit, and graph publish
- NullBackend callback continues on another thread
- RT callback is continuously wrapped by `assert_no_alloc`
- result: crash 0, allocation violations 0, ordering assertion failures 0
- `graph_swaps = 500`
- `graphs_retired = 501`, including ordered final shutdown retirement

The separate basedrop gate remains:

- normal CI: 256 swaps
- ignored manual gate: 10,000 swaps
- Miri smoke: 32 swaps

## Integrated Service Flow Test

`engine_service_flow` verifies:

```text
generate f32 WAV
  -> MediaImportService::import_wav
  -> AddMediaAsset commit
  -> AddTrack + AddClip batch
  -> save_project
  -> NullBackend playback
```

It also verifies the dedicated Service thread can commit and publish before RT continues, then
perform ordered shutdown.

## AddMediaAsset Difference Table

| Area | Before | After |
| --- | --- | --- |
| command catalog | no media registration command | `CommandKind::AddMediaAsset` |
| command payload | none | complete pre-resolved `MediaAsset` |
| availability | n/a | `Available` |
| permission | n/a | `Safe` |
| validation | project aggregate only | duplicate ID + non-empty proxy/hash |
| structured diff | no media target/value | `DiffTarget::Media` / `DiffValue::MediaAsset` |
| persistence schema | `MediaAsset` already persisted | unchanged |
| I/O ownership | no import path | remains outside float-core |

## Manual CPAL Example

Procedure:

```text
ffmpeg -hide_banner -loglevel error \
  -f lavfi -i 'sine=frequency=440:duration=0.15:sample_rate=44100' \
  -c:a pcm_f32le /tmp/float-phase0-test.wav

cargo run -p float-engine --example play_timeline -- \
  /tmp/float-phase0-test.wav \
  /tmp/float-phase0-manual.floatproj
```

Observed result:

```text
played=14400 frames sample_rate=96000
device="Steinberg UR22C Streaming/Music"
project=/tmp/float-phase0-manual.floatproj
graph_swaps=2 retired=3
```

The 44.1 kHz source was resampled to the device/project rate of 96 kHz. The generated project
contained `project.json`, `manifests/current.json`, copied original, and f32 proxy. Audio output
completed without a structured backend error.

## Unsafe Inventory

First-party changes: none.

Transitive unsafe remains inside dependencies that implement platform audio, deferred
reclamation, lock-free queues, decoding, and resampling, including CPAL/CoreAudio, basedrop,
rtrb, Symphonia, and Rubato.

## ADR Candidates

1. **Compile-before-commit Service policy**:
   EngineService compiles a proposal draft before committing it, preventing an unplayable
   snapshot from being committed through the playback Service.
2. **Phase 0 memory-resident proxy**:
   `Arc<[f32]>` is the normative Phase 0 path; mmap/read-ahead replaces it in Phase 1 without
   changing Core media records.
3. **Backend capability tri-state**:
   unsupported and unqueryable are distinct. CPAL-portable unknown values must not be presented
   as supported or unsupported.
4. **Polling backend topology events**:
   device/default changes use snapshot polling until a portable or host-specific notification
   layer is justified.
5. **SetParam overflow coalescing**:
   queue-full SetParam uses per-parameter preallocated atomic mailboxes; gesture/bypass reservation
   remains a Phase 3 extension.
6. **Balance pan for Phase 0 exactness**:
   center preserves both channels exactly. A later constant-power pan law would be a deliberate,
   tested behavioral change.
7. **Explicit RT-detach shutdown**:
   backend stream/RT processor must be dropped before Collector cleanup. Failure is structured,
   not silently leaked or panicked.

## Unresolved Issues

- Phase 1 mmap/read-ahead proxy streaming and bounded memory policy.
- Peak pyramid generation and invalidation.
- Compressed import formats and richer WAV/channel-layout metadata.
- `ExternalOriginalWithProxy` and `ProxyOnlyRecovered` Service workflows.
- Same-SR f32 original/proxy dedup optimization.
- Project-SR/device-SR negotiation when the device cannot open the project rate.
- Multichannel downmix/layout policy; Phase 0 uses mono duplicate or first stereo pair.
- Native push hotplug/default notifications where host APIs provide them.
- Scheduled absolute-time events and cross-block distribution.
- Gesture/bypass event reservation and plugin processor lifecycle.
- Device-specific xrun and callback-duration instrumentation under real CPAL load.
- Windows WASAPI shared runtime test and macOS/Windows CI device labs.

## Next Task Handoff

For the Tauri single-webview + minimal Tool API task:

- Keep `EngineServiceThread` in the Tauri Core process.
- Give the webview only thin façade operations:
  apply batch, query immutable state, transport control, and subscribe to backend/runtime events.
- Do not expose CPAL types or `RtProcessor` through Tauri IPC.
- `play`, `stop`, and `seek` call `TransportControl`; they are not project Commands.
- Imported files must enter through `MediaImportService`, then `AddMediaAsset`.
- UI/Tool API edits use the existing CommandBus path through `EngineServiceThread::apply_batch`.
- Start with one webview and deny-by-default Tauri command permissions as required by v3.3.
- Surface `BackendCapabilities` unknown values explicitly in the audio settings UI.

## Commands and Output Summary

```text
cargo test --workspace --locked
  52 passed, 0 failed, 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed, 0 warnings

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed, 0 warnings

cargo fmt --all -- --check
  passed

cargo test -p float-media
  3 passed

cargo test -p float-engine --all-targets -- --nocapture
  basedrop: 2 passed, 1 ignored
  Engine Service flow: 2 passed
  playback/RT: 10 passed

cargo test --release -p float-engine --test playback_phase0 \
  rt_block_time_distribution_is_reported -- --exact --nocapture
  median 584 ns / p99 750 ns / max 12,583 ns / alloc violations 0

cargo test --release -p float-engine --test playback_phase0 \
  graph_swap_stress_remains_allocation_free_on_rt_thread -- --exact
  500 swaps passed / alloc violations 0

cargo run -p float-engine --example play_timeline -- \
  /tmp/float-phase0-test.wav /tmp/float-phase0-manual.floatproj
  CPAL playback and save passed at 96 kHz
```

## Commits

```text
de68418 feat: add wav import and media registration
29922ec feat: implement phase 0 audio playback engine
```
