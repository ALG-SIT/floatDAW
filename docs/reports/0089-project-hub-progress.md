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
