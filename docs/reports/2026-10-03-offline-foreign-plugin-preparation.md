# Cold offline foreign instrument preparation, 2026-10-03

Branch: `codex61/offline-warmup`; isolated `floatAIDAW-wt-offline` build outputs.
Decision: [ADR-0098](../adr/0098-offline-foreign-plugin-preparation.md), amending
[ADR-0094](../adr/0094-plugin-production-lifecycle.md).

## Cause and controlled evidence

The offline cache checked sandbox health/heartbeat, rebuilt staging, reset the
processor and immediately consumed the selected range faster than wall time.
Sandbox READY is not a vendor sample/preset load-complete signal. The previous
report's successful real-time Massive X audio therefore did not establish cold
offline readiness. The saved Bassy Circuit project used here has one MIDI track,
revision 15 and blob `d9d97ea1f9c3eb5aadddb882ea4b8b3356d9d770d4597976e856a7baed05b98b`.

An otherwise identical release control temporarily set only `OFFLINE_WARMUP`
to zero, retaining the new processing-only VST3 reset. A fresh headless runtime
opened a copy of that project; its FIRST preview (192000 frames) took 0.53 s,
peak 0, RMS 0, -120 dBTP and full-range silence. With five-second preparation,
fresh first previews and exports became non-silent. This establishes the
wall-time preparation race for this saved state/context. It does not identify
the vendor's private loader implementation or prove a universal five-second
loading bound.

The fake delayed loader likewise failed its first-render non-silence assertion
with preparation disabled and passed with preparation enabled. The stand-in's
gain changes only after 100ms wall time since simulated restoration; processing
more blocks does not accelerate it. Tests also cover budget uncertainty,
cancellation without marking incomplete preparation complete, retained identity
and repeated samples, and existing pool reuse across edits.

Inspection separately found VST3 `reset()` called the full component restart,
including `setActive(false/true)`, on every pass. That lifecycle can release
vendor resources. Routine reset now cycles only `setProcessing`; saved state
and activation remain intact. Actual restartComponent requests keep the existing
full restart path. The zero-budget control was already using processing-only
reset, so changing activation alone did not fix its silence. Whether the old
activation cycle independently restarted this vendor's load was not measured.

## Change and limits

Preparation uses the existing offline worker/pool, isolated from real-time
processors. Newly created/restored enabled foreign processors receive silent
input buses at real-time pace for a shared five-second budget. No project MIDI,
automation or timeline advance occurs. Child main loops continue their existing
message pumps. The control side retains prepared Arc identities; unchanged
instances are reused across renders, while replaced instances prepare again.
Per-render staging and processor history still reset. No state restore occurs
in routine reset and preparation output is discarded.

Export cancellation is checked during health waits, between each child and in
10ms pacing slices. Existing per-child process/startup waits still bound in-flight
operations; a vendor call already in progress cannot be interrupted instantly.
No eager background pool was added, avoiding another startup/version/cancellation
lifecycle competing with real-time playback.

VST3/AU expose no common sample-load-complete signal. Every enabled foreign
processor therefore retains a `plugin_load_readiness_unverified` warning even
after preparation or on a warm retry. Preview uses `fidelity.warnings`; export
uses `ExportProgress.warnings` and the existing `degraded` flag. The latter now
also covers loading uncertainty; all UI locales say export completed with
warnings, avoiding a false assertion that an available instrument was bypassed.
A loader taking longer can still be silent; warnings do not claim detected
silence or readiness. State-size, restart-flag quiescence and silence heuristics
were rejected because animation and legitimately silent programs confound them.

No CommandBus, project schema, RPC method, dependencies, shared-memory layout or
audio callback changed. The added FFI call stays in float-vst3's existing unsafe
boundary, with a SAFETY comment and repeated SDK state/reset/output coverage.

## Installed instruments and SDK references

Windows/MSVC release, SDK bridge required, tool-inherited launch context,
isolated `FLOAT_CONFIG_DIR`, own matching release sidecar. The valid saved projects
and their catalog were copied from the prior live-capture worktree; originals
were never edited. No vendor browser, Native Access, NI configuration, Explorer
parent substitution or GUI was used. Kontakt is Factory Library 2 Grand Piano,
one track, revision 3, blob
`128e3ec08fec889a891b4c37530f03f95039fcb01d2220a74beab3fe48532d59`.

Both instruments hold MIDI 48/55/60 at velocity 110 for two bars at 120 BPM.
Each table row opens a separate fresh runtime and executes that operation FIRST,
without preceding playback, preview or export. 48kHz stereo, 192000 frames;
exports are 24-bit, whole arrangement, zero extra tail. NullBackend is paced at
48kHz/256; no physical device or real-time continuity certification is claimed.
Seconds measure response/file completion including client overhead; export
timers include approximately 0.3s event-subscription setup.

| First operation | Seconds | Peak | RMS | LUFS | dBTP |
| --- | ---: | ---: | ---: | ---: | ---: |
| Massive X preview, zero-budget control | 0.53 | 0.000000 | 0.000000 | undefined | -120.00000 |
| Massive X preview | 6.49 | 0.401736 | 0.132755 | -16.76973 | -7.91309 |
| Massive X export | 6.34 | 0.379528 | 0.127379 | -17.26641 | -8.40282 |
| Kontakt preview | 7.81 | 0.551620 | 0.057987 | -20.33384 | -5.16461 |
| Kontakt export | 7.69 | 0.551620 | 0.057987 | -20.33385 | -5.16461 |

All prepared rows have no analyzed silence regions. Massive X Animator remains
vendor/time dependent; its preview/export and separate fresh runs are not claimed
bit-exact. SDK note-expression-synth and AGain each matched the zero-budget
control exactly: 192000 stereo frames / 384000 samples, max and RMS difference 0,
`float-audio-lab compare --tolerance 0`, identical true. The synth measured
-12.38852 LUFS / -3.32205 dBTP; AGain -33.40692 LUFS / -28.30526 dBTP.

## Reproduction and artifacts

All ignored artifacts are under this worktree's `tmp/offline/`. `env.ps1` records
the SDK/reference bundle settings and debug sidecar for tests. `verify.py` uses
the release sidecar and separate configuration/run directories. Launch output
is always redirected to a file; discovery tokens are not reproduced here.

```powershell
# Set STEINBERG_VST3_SDK_DIR and the four FLOAT_VST3_*_BUNDLE variables.
# Set FLOAT_REQUIRE_VST3_SDK=1 and own matching FLOAT_PLUGIN_HOST.
floatctl launch --project P --no-audio --http-port 0 > launch.json
floatctl --project P render_preview '{"range":{"start_sample":0,"end_sample":192000}}'
# Separate freshly reopened copy for first export; subscribe to events first.
floatctl --project P export_audio '{"config":{"output_path":"C:\\run\\out.wav","target_hz":48000,"bits_per_sample":24,"range_kind":"all","is_stem":false,"tail_seconds":0}}'
float-audio-lab analyze --wav C:\run\out.wav --report-json analysis.json
floatctl --project P shutdown
```

Run directories: `mx-preview-control-zero`, `mx-preview-delivery`, `mx-export-delivery`,
`kontakt-preview-delivery`, `kontakt-export-delivery`, `sdk-{synth,again}-preview-{control-zero,delivery}`.
Each contains state, numeric summary and raw preview/audio or WAV, with export
progress events where applicable. `numeric-results.json` and
`sdk-{synth,again}-comparison.json` collect the measurements. No screenshots
apply: no GUI or native editor was opened.

## Validation

The final serialized gates passed with all four SDK bundles,
`FLOAT_REQUIRE_VST3_SDK=1`, and this worktree's debug sidecar. Training requirements
were installed into this worktree's own venv and put on PATH for ONNX fixtures.

| Gate | Result / log under `tmp/offline/` |
| --- | --- |
| `cargo fmt --all -- --check` | pass, `final-fmt.log` |
| `cargo clippy --workspace --all-targets -- -D warnings` | pass, `final-clippy.log` |
| `cargo test --workspace -- --test-threads=1` | 983 passed / 0 failed / 8 ignored, including doctests; `workspace-tests.log` |
| `cargo test -p float-engine -p float-vst3 -p float-plugin-sandbox -- --test-threads=1` | pass, `verified-targeted-tests.log`; later pacing refinement also passed the full workspace gate |
| `cargo test -p float-engine --test golden_render_0082 -- --test-threads=1` | 3 passed; WAVs unchanged; `final-golden.log` |
| `cargo build --release -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins` | pass; final instrument/SDK rows used this build; `delivery-release-build.log` |
| `npm ci`; `npm run build`; `npm test` in `apps/desktop` | pass; 525 Vitest + 9 bundle tests; `offline-npm-ci.log`, `final-npm-{build,test}.log` |

Ignored hardware/performance tests were not counted as successes. Normal MSVC
builds emitted the existing localized linker-stdout warnings; combined release
`--bins` builds also reported a Cargo PDB filename collision. The builds completed
and Clippy passed with warnings denied. No suppression or threshold relaxation
was introduced. Frontend build retained its existing large-chunk warning.

Initial runs exposed the intentional warning-contract changes in three existing
test files; those assertions now require the exact warning and affected instance,
while retaining audio equality/health checks. An RT worker deadline test failed
during concurrent release LTO; its serialized rerun passed with the original
threshold. Concurrency as the cause was not independently isolated. One early
export monitor matched an underscore
instead of the actual hyphenated event name and timed out despite completed export;
the corrected driver verified a separate cold runtime. These attempts remain in
local logs and are not counted as passing gates.

No push or hosted GitHub Actions run. macOS/AU, physical devices, arbitrary large
sample libraries and long-duration production are unverified. Five seconds is a
minimum settling opportunity with explicit uncertainty, not a readiness guarantee.

All owned headless runtimes were shut down through floatctl. Final process
inventory found no executable under this worktree running. No windows, servers,
or sibling worktree processes were opened or stopped. Release executable SHA-256
values are retained in `tmp/offline/delivery-binary-hashes.json`.
