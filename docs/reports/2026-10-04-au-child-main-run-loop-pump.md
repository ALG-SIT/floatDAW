# AU child main-run-loop servicing and late MIDI note recovery

## Finding

An AU instrument can accept its restored state and report healthy while still
producing no audio for MIDI notes delivered during normal playback. In a clean
paced-Null reproduction, the original Midnight Drums part was silent until the
AU child's main thread serviced its Core Foundation run loop while the processor
worker continued rendering. Pumping that run loop from the AU child control loop
restored the original instrument without changing its state or MIDI.

The first source note is at project sample 265,846 (48 kHz, 5.53846 s). It falls
at sample offset 118 in the 128-frame block beginning at sample 265,728. The
source project contains 1,976 Drums notes. Both the saved project state
`91bf8da3…` and the original K:Pop Drums preset state `652c3af5…` showed the
same behavior.

## Evidence

The comparison used isolated project copies, `floatctl launch --no-audio`, a
48 kHz / 256-frame paced Null backend, and an 8-second capture from timeline
sample zero. This is a sandbox/engine reproduction, not a physical-device RT
measurement.

With the unmodified child host (`b75627d0…`), two clean captures each contained
387,072 frames and were exactly silent. The engine xrun, capture-drop, and
plugin-underrun deltas were all zero, the plugin remained available, and the
backend reported no events.

With a private host differing only by an unconditional main-run-loop pump in the
AU child's non-RT control loop (`37391142…`), both states rendered the first
source note. The saved project state reached peak 0.78147 and RMS 0.03392; the
library preset reached peak 0.66182 and RMS 0.03346. First activity appeared in
the 20 ms window at capture sample 265,920, consistent with the source event
near sample 265,846 and the window's 960-frame resolution. Both captures had
zero engine xrun, capture-drop, and plugin-underrun deltas and no backend
events. The exact reports and untrimmed captures remain under
`tmp/demo-audit-20261003/worker-native-other/`.

Additional native-AU probes showed that waiting or calling `AudioUnitReset`
without continued worker rendering did not recover the later note. Continued
worker rendering while the main thread pumped its run loop did. This supports a
main-thread servicing cause for this reproduction; it does not establish a
vendor-independent readiness contract or explain every AU's loading behavior.

## Change and scope

The AU child control loop now calls the existing
`NativeEditor::pump_main_run_loop()` each iteration, including when no editor is
open. The loop already wakes to check child health and commands. The VST3 child
uses the same pump unconditionally. AU processing, MIDI offsets, state restore,
and the RT worker were not changed.

The Apple SDK's Audio Unit dual-scheduling property was not accepted by this
instrument (`AudioUnitSetProperty` and property-info query both returned
`-10879`), so this fix does not depend on scheduled-event flags. This result is
specific to the tested AU and should not be treated as proof that all plug-ins
support dual scheduling.

## Validation boundary

The permanent AU pump passed the focused macOS AU sandbox instrument smoke test,
`cargo fmt --package float-plugin-sandbox -- --check`,
`cargo clippy -p float-plugin-sandbox --all-targets -- -D warnings`, and a
release build of `float-plugin-host`. The production-source release host
(`ee0564fb…`) reproduced positive 8-second paced-Null captures with both the
saved project state and original preset state. These are not physical-device RT
measurements.

Two independent fresh offline renders of the full original Drums part now use
the saved `91bf8da3…` state, retain all 1,976 source MIDI notes, and produce
11,544,000 frames at 48 kHz in 32-bit float. Both renders have finite samples,
no active repeated 128/256/512/1024-frame blocks, no internal exact-zero gaps
beyond the 5.54-second source lead-in, and positive 100-ms windows at all
1,976 expected note onsets. Their 20-ms envelope correlation is 0.99787 and
whole-render RMS differs by 0.0046 dB. Separate fresh one-hit CommandBus
probes for rare keys 37, 46, and 48 also produced nonzero audio. The detailed
measurements and uncompressed WAVs remain in
`tmp/demo-audit-20261003/worker-native-other/`.

The chosen take6 raw peak is 1.0743 (21 scalar samples above unity) and take5
peak is 1.0929 (37 scalar samples above unity); both are finite 32-bit float
headroom, not integer PCM saturation. Take6 compared with the current AAC decode
after a uniform -4 dB gain has 20 ms and 2 s envelope correlations of 0.99801
and 0.99925; whole-file RMS differs by 0.035 dB and peak is 0.67784 versus
0.67034. The first source note is at sample 265,846 (key 36, velocity 94);
take6's first nonzero sample is 266,108 (+262 frames, 5.458 ms), while AAC's
is 265,920 (+74 frames, 1.542 ms). No offset or crop was applied. The old raw
stem has an exact 40 ms leading zero run followed by pre-note activity to
1.0666 s, then silence until the first source note; this may be residual
synchronization audio from the earlier capture workflow. The AAC decode and
new Float32 prints remain silent through the source lead-in.

The AU reports continue to carry
`plugin_load_readiness_unverified` as a degraded warning. Runtime status says
the plugin is available with zero reported underruns, and observed positive
audio proves the tested notes rendered; this does not convert the warning into
a vendor readiness guarantee. The diagnostic Worker did not change source song projects or factory assets.
The coordinator subsequently replaced the factory Drums AAC using verified take6. The non-macOS no-SDK Linux check passed after the VST3 stub signature was
reconciled: all 11 tests passed, the VST3 stub Clippy check passed, and
`cargo check -p float-plugin-sandbox --all-targets --target
x86_64-unknown-linux-gnu` passed with the SDK disabled. The coordinator also completed workspace formatting, strict Clippy, all tests,
Miri, release compilation, agent acceptance, and the 15-case backend-absence
matrix after the final shared-source fixes.
