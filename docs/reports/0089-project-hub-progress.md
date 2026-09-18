# Project hub and plugin hosting: interim verification

This is an interim record, not the task's acceptance verdict. Native foreign editor
lifecycle, multibus routing, full CI gates and release/device performance remain in
progress. Source changes are on `codex/host-contracts`, with isolated worker branches.

## UI and command behavior

The macOS app bundle was launched with a disposable `FLOAT_CONFIG_DIR` and
`--no-audio`. Computer Use verified the projectless home, settings before project
creation, sample selection, native destination-picker cancellation and retry.
Creating Pulse opened two MIDI tracks. The detached Float Synth editor changed
Attack from 10 to 25 ms, closing it preserved the value in the main window, and
Undo restored 10 ms. This run preceded the later display-name/preset polish;
that polish still needs its native replay.

The preset endpoint now validates the entire parameter map before one revision-
fenced CommandBus transaction. A test rejects a partially invalid preset without
changing state, accepts two parameters in one revision, then undoes both together.
The detached capability grants only own-instance reads/parameter writes/close and
app-settings reads; the capability and automation-contract tests passed.

Integrated frontend verification: `npm test` passed 41 files / 292 tests;
`npm run build` passed. Vite reported an existing ineffective dynamic import and
an entry chunk above 500 kB (616.80 kB before gzip), so this was not warning-free.

## Live plugin processing (debug, 48 kHz, NullBackend)

`scripts/verify_plugin_host.py` launches an isolated real headless host, inserts
notes through CommandBus, requires available plugin health, renders finite audible
samples, saves an opaque plugin state blob, waits for the process/session lock to
exit, and reloads the saved project. These checks exercise real plugin binaries;
they are not hardware speaker/loopback captures or CPU benchmarks.

| Plugin | Backend / role | Peak | RMS | Save/reload | Artifact directory |
| --- | --- | ---: | ---: | --- | --- |
| Apple LowPass | AU / effect | 0.0605674 | 0.0369832 | Passed | `tmp/0089/live-au-lowpass-retry` |
| Steinberg SDK AGain | VST3 / effect | 0.0604724 | 0.0183687 | Passed | `tmp/0089/live-vst3-again-retry` |
| Steinberg SDK Note Expression Synth | VST3 / instrument | 0.0746773 | 0.0231920 | Passed | `tmp/0089/live-vst3-note-expression` |

AGain additionally passed explicit `vst3:0=0.5` parameter commit/save/reload in
`tmp/0089/live-vst3-again-parameter`. Reports include the tested desktop binary
SHA-256, parameter metadata, plugin health, state hash and before/after WAV files.
Audible output after reload is checked; arbitrary third-party instruments are not
asserted bit-exact across instantiation. Artifacts are local and excluded from Git.

Example reproduction after building the desktop, scanner and plugin-host binaries:

```bash
python3 scripts/verify_plugin_host.py --bin-dir target/debug \
  --output tmp/0089/au-lowpass-new-run \
  --plugin-id 'au:aufx:lpas:appl' --role effect
python3 scripts/verify_plugin_host.py --bin-dir target/debug \
  --output tmp/0089/vst3-again-new-run \
  --plugin-id "vst3:$PWD/target/vst3sdk-xcode/VST3/Release/again.vst3" \
  --role effect --parameter 'vst3:0=0.5'
```

An initial harness run raced shutdown acknowledgment against process exit and
failed the reload session lock. The harness now waits for process exit; the retry
passed. A missing backend prefix was rejected by CommandBus as expected; the
corrected VST3 invocation is shown above. Neither failed attempt is counted as a
successful live validation.

## Subsequent real-plugin and full-gate findings

The same isolated host harness also passed AU Vital (instrument), AU Raum
(effect), and VST3 Raum (effect), including available health after save/reload.

| Artifact directory | Peak before save | RMS before save |
| --- | ---: | ---: |
| `tmp/0089/live-au-vital` | 0.3583130 | 0.1260157 |
| `tmp/0089/live-au-raum` | 0.1862811 | 0.0527560 |
| `tmp/0089/live-vst3-raum` | 0.1862811 | 0.0527560 |

VST3 Vital is **not passed**: `tmp/0089/live-vst3-vital-bounded` saved its
opaque state but reloaded with `plugin_state_load_failed`. Audible fallback output
does not satisfy the harness because plugin health must remain available.

`cargo test --workspace` failed two sandbox tests in
`tmp/0089/workspace-tests-interim.log`: dynamic latency and latency clamping.
The real SDK HostChecker reported controller parameter updates, component
activation, and controller termination on the wrong thread. SDK thread ownership
is being corrected; these tests have not been disabled or counted as successful.

The existing `shared_cell_miri_smoke` gate passed under nightly Miri. This does not
substitute for the still-pending multibus audio-path and full workspace gates.

## Native WebView regression checkpoint

On the integrated `a156c49` checkpoint, `npm run e2e:build` and `npm run e2e`
passed: `uirun01.spec.ts` (2 tests) and `resync.spec.ts` (4 tests). The run used
`FLOAT_CONFIG_DIR=tmp/0089/e2e-config`, a disposable
`/tmp/float-e2e-0089.floatproj`, and the root worktree's own debug binary.
The log is `tmp/0089/e2e-native.log`; no matching test process remained after
completion. These existing cases cover authoritative-state/DOM agreement and
foreground/event-loss recovery, not native third-party editor interaction.
The build emitted a libc++ deployment-target warning as well as the noted Vite
warnings. The `e2e` binary is test-only and must be replaced by a normal build for
product and subsequent real-plugin checks.

## Live React/backend routing UI checkpoint

The root `floatui` Chromium session connected to a real headless runtime for
`tmp/0089/floatui-routing.floatproj`. Audio preferences listed the UR22C audio
and MIDI ports; automation-only file/injected sources were absent from the
preferences dropdown. Screenshot: `tmp/0089/settings-audio-live.png`.

A CommandBus fixture created Keys (audio + Apple LowPass) and Room (bus), then
an ordinary send. `get_plugin_bus_layouts` returned the live stereo input/output
and 128-sample latency. A real UI PRE/POST click changed the backend send to PRE;
`mixer-snapshot.json` and `mixer-backend-state.json` both reported revision 3 with
no UI errors. This proves ordinary-send UI wiring; plugin-port routing is still
pending its graph integration and separate sound test.

The screenshot exposed undersized bus selectors. Labels now use 11 px, selectors
12 px with 28 px height, stacked within a wider strip, and keyboard focus has a
visible outline. Verified screenshot:
`tmp/0089/mixer-send-controls-readable.png`. Frontend build and all 42 files /
303 tests passed after this polish; the previously noted Vite warnings remain.


## State-stream and live VST3 regression follow-up

The earlier Vital VST3 failure is resolved by `89724d3`. The component received
truncated state because the host returned failure on a successful final short
IBStream read. The implementation now follows the SDK MemoryStream contract:
return success and report the actual byte count, including EOF. The optional
controller `setComponentState` may return the SDK base implementation's
`kNotImplemented`; genuine component restore failures remain errors.

- `PATH=/opt/homebrew/bin:$PATH cargo test -p float-vst3 -- --nocapture`: 10 passed,
  including a bridge short-read/EOF regression and real SDK bundles.
- Targeted format and Clippy with `-D warnings`: passed.
- `python3 scripts/verify_plugin_host.py --bin-dir target/debug --output
  tmp/0089/live-vst3-vital-stream-fixed --plugin-id
  vst3:/Library/Audio/Plug-Ins/VST3/Vital.vst3 --role instrument`: passed.
  The isolated project was saved, its runtime shut down, then reopened. Health
  remained available. Offline before/after peak was 0.358339459 and RMS
  0.126015731. Realtime before/after peak was 0.491481125 / 0.358336449,
  RMS 0.068073899 / 0.067306697; both reported zero dropped samples,
  non-finite samples, and xrun delta. Different realtime values are reported,
  not asserted bit-exact. Binary hashes and full measurements are in the report.
- After integrating main-thread controller drain, latency publication and
  transient bypass lifecycle fixes, `FLOAT_REQUIRE_VST3_SDK=1 cargo test
  -p float-plugin-sandbox --features vst3-child --test sandbox vst3_ -- --nocapture`
  passed all six tests, including the previously failing dynamic latency and
  clamp tests. Log: `tmp/0089/vst3-thread-complete.log`.

These results are targeted regressions, not the final performance or full
hardware acceptance gate. Multibus graph integration remains under review.
