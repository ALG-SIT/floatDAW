# AUv2 and VST3 hosting verification (2026-09-28)

## Scope and changes

Tested installed AUv2 and VST3 effects and instruments on a Mac Studio with a Steinberg UR22C. The existing sandbox host already processed external audio and MIDI, saved opaque state, and isolated plug-in processes. This pass added a real AU instrument state/MIDI regression test, preserved a VST3 processor whose optional controller rejects restored component state, enabled stopped-transport audition of sandboxed instruments, and corrected callback timing telemetry that counted ordinary device arrival jitter as an xrun. The load script now checks external plug-in health and captured audio.

The VST3 controller outcome is deliberately visible as `plugin_controller_state_restore_failed`: audio state is restored and the instance stays available, while editor state is not claimed to match. A processor state failure remains unavailable.

## Installed plug-in acceptance

Each headless project was saved, reloaded, and checked for available health, finite nonzero offline/real-time output, and zero dropped capture samples and xruns. The reports and WAVs are under the ignored `tmp/` directories below; they are local evidence, not repository artifacts.

| Format and role | Installed plug-in | Reloaded real-time peak / RMS | Result |
| --- | --- | ---: | --- |
| AUv2 effect | Apple LowPass (`au:aufx:lpas:appl`) | 0.06739 / 0.01838 | Full state and audio pass |
| AUv2 instrument | Apple DLSMusicDevice (`au:aumu:dls :appl`) | 0.04918 / 0.01135 | MIDI, state, and audio pass |
| VST3 effect | Native Instruments Raum | 0.10714 / 0.02719 | Audio pass; controller state rejected, warning emitted |
| VST3 instrument | Vital | 0.35834 / 0.12580 | MIDI, state, and audio pass |

Reports: `tmp/plugin-verify-au-lowpass-20260928/report.json`, `tmp/plugin-verify-au-dls-20260928/report.json`, `tmp/plugin-verify-raum-vst3-20260928/report.json`, and `tmp/plugin-verify-vst3-vital-20260928/report.json`. The Raum offline output was bit-identical before and after reload. The stopped-transport Vital audition regression test also passed with its installed bundle.

The production `.app` opened the saved Raum project, showed one available plug-in in its device chain, and opened the detached editor. That editor showed **“No editable parameters available for this plugin”**; the native view did not open. Raum audio hosting is verified, but parameter editing and its native GUI are not verified as working in the product. This remains a functional limitation. The real React UI was also exercised in Chromium against the AU LowPass project: the UI and backend both reported revision 2 and one track with no console errors (`tmp/plugin-ui-au-lowpass-20260928/`). Native WKWebView E2E passed 6 tests after making the empty-project selector independent of locale.

## Performance observations

Load runs used the release binaries, macOS arm64, 48 kHz project and NullBackend, 256 frames, 20 seconds per run. CPU percentage sums the main host and sandbox children; 100% is approximately one core. Track gain was normalized for external instruments with multiple tracks and external effects at 32 tracks to keep captured output within full scale. These measurements compare load at the stated settings, not plug-in quality or a universal capacity limit.

| Plug-in | Eight tracks: median CPU across three runs | Eight tracks: maximum RSS | Eight tracks: xruns / drops | 32 tracks: CPU / maximum RSS / xruns |
| --- | ---: | ---: | ---: | ---: |
| Apple LowPass | 65.9% | 335.8 MiB | 0 / 0 in all runs | 1429% / 1278.6 MiB / 0 |
| Apple DLSMusicDevice | 65.6% | 441.5 MiB | 0 / 0 in all runs | 1409% / 1708.9 MiB / 0 |
| Raum | 84.6% | 1623.8 MiB | 0 / 0 in all runs | 1419% / 6451.6 MiB / 0 |
| Vital | 80.3% | 3413.1 MiB | 0 / 0 in all runs | 1416% / 13578.5 MiB / 0 |

The 32-track values are one run per plug-in. They show substantial memory growth from one sandbox process per instance and should not be read as stable upper limits. A separate eight-track built-in-synth NullBackend baseline produced 9 xruns in a 20-second run even after the timing correction (worst callback 116 ms); that unexplained stall is still a performance issue. An initial unnormalized 32-track Raum mix exceeded full scale; the normalized rerun passed the audio gate.

One-track, 10-second UR22C output-device runs produced finite nonzero captures and zero dropped samples/xruns for all four plug-ins after the timing correction. The Apple LowPass run used actual 96 kHz / 256 frames. The other three negotiated actual 48 kHz while the project requested 96 kHz, so they verified the device/resampling path at 48 kHz, not native 96 kHz plug-in processing. No physical loopback recording or extended-duration soak test was performed. Device reports are in `tmp/perf-*-ur22c-96k*/report.json`.

## Gates

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --workspace --all-targets -- -D warnings`: pass.
- `cargo test --workspace --no-fail-fast`: 93 suites, 671 passed, 0 failed, 8 ignored.
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`: pass.
- `apps/desktop`: `npm ci`, `npm run build`, `npm test`: pass, 45 files and 425 tests.
- `npm run e2e:build && npm run e2e`: pass, 2 files and 6 native tests.
- `scripts/agent_accept.sh` and `scripts/plugin_degrade_matrix.sh`: pass; 15 degrade combinations.
- Release CLI/host/scanner build and `npm run bundle`: pass. The product app was launched for the Raum UI check.

## Remaining limits

The Raum editor limitation, the built-in NullBackend stall, 32-track memory growth, physical DAC output, and long-running stability need separate follow-up evidence. The installed-plug-in checks cover the four named plug-ins and this Mac; they do not establish compatibility with every AUv2/VST3 plug-in or SDK/OS combination.
