# ADR-0103: Select native offline processing before foreign plugin activation

- Status: Accepted design; native audio acceptance in progress
- Date: 2026-10-04

## Context

The host renders file exports faster than the audio device clock, but its VST3 adapter previously used `kRealtime` in both `ProcessSetup` and `ProcessData`. The Audio Unit adapter did not request `kAudioUnitProperty_OfflineRender`. A streaming instrument may therefore run disk loading according to realtime assumptions during a fast export. Successful sandbox callbacks and active note attacks cannot demonstrate that the instrument sustained every voice until its MIDI note-off.

Kontakt Strings exports showed substantial loss during the final held chord even after the control-thread reset and warmup alignment corrections in ADR-0102. Incorrect processing mode is a confirmed host contract error; whether it explains that audio loss requires separate vendor rendering evidence.

## Decision

Create file-render graphs with an offline-only compiler and pool. Live playback retains its realtime defaults. Pass the requested native mode through sandbox child startup options rather than changing an active realtime component in place.

For VST3, configure `kOffline` during `setupProcessing` before component activation and pass that same mode in every `ProcessData`. Keep the existing public realtime loading path compatible. Do not use `kPrefetch` or change mode without a new setup operation.

For AU, request `kAudioUnitProperty_OfflineRender` on global scope, element zero, as a writable `UInt32(1)` before `AudioUnitInitialize`. Confirm the requested value with a readback. Preserve explicit outcomes for realtime, confirmed offline, and unsupported or unconfirmed offline. An unconfirmed readback requests realtime again; unexpected property query or setting failures fail initialization. Unsupported or unconfirmed offline mode is visible in graph warnings rather than being treated as confirmed offline support.

Keep the reset-before-settling protocol in ADR-0102. These operations run in non-RT initialization or control code; they do not add device callback waits, allocation, locks, or file access. Plugin state, instruments, project schema, and the shared-memory layout are unchanged.

## Consequences

A vendor that rejects offline processing may fail preparation or report an explicit AU fallback warning. Realtime fallback is not evidence that fast file export is safe. Production must verify the resulting source audio, including held-note windows and independent prints; otherwise use a separately verified realtime rendering workflow.

Native mode acceptance is distinct from sample-library readiness. Retain `plugin_load_readiness_unverified` because neither a mode readback nor a paced silent warmup proves completion of a vendor's asynchronous sample loading.

## Validation

Adapter tests cover VST3 setup/data mode parity, child argument parsing, realtime defaults, compiler isolation, and explicit AU property outcomes and warning propagation. The actual Kontakt AU component accepted and read back the offline property at 48 kHz with a 128-frame capacity; that initialization probe did not load a preset or render notes. Native source rendering comparisons and final demo acceptance are recorded separately in `docs/reports/2026-10-03-demo-audio-verification.md`.
