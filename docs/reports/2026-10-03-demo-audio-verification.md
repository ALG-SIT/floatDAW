# Factory demo audio verification

- Started: 2026-10-03; verification continued on 2026-10-04 JST.
- Status: local delivery and acceptance completed. All five final masters, fresh factory replay/React UI, self-contained saved copies, actual signed-app full exports, and representative hardware captures are verified. Original external instruments are baked into portable STEMs; the current Drums source-render silence and offline source-STEM streaming defect are repaired. The numeric hardware comparison retains a small Pixel chorus residual. Human listening, Developer ID/notarization/Gatekeeper, mounted-DMG launch, and GitHub Actions are not claimed; the installed `/Applications` app is unchanged.
- Checkout: `claude/demo-songs-0102`, based on `5e3e8d0`. Existing production changes were retained.
- Local evidence: `tmp/demo-audit-20261003/` (ignored, not a distributable or committed artifact).

## Acceptance scope

Replace the factory songs with five portable demos. Kaleidoscope Caravan must preserve its original Kontakt instruments, bake external dependencies into STEMs, and use stock processing in the delivered project. Trailblazer Rush and Pixel Lanterns use stock instruments. Wild Fanfare and Midnight Runaway bake external instruments into STEMs and retain editable stock processing/instruments where applicable.

Instantiate each actual factory template through `create_project_from_template`, reopen it with all external plugin backends disabled, export the complete project, and compare the result against its accepted master. Check media references, fresh instance identifiers, frontend/backend agreement, finite audio, clipping, band balance, independent EBU loudness and true peak, and actual device captures. Inspect the built application's resources after packaging.

## Confirmed defects and repairs

### Long pitched media lost audio after reopening

The immediate resident import rendered correctly, but graph pitch/stretch precompilation read a reopened streaming proxy through its finite RT read-ahead ring. Uncached pages returned silence and became permanent gaps in the compiled audio. Precompilation now reads the complete resident/mapped sample slice on the non-RT thread; out-of-range padding is preserved. There is no new unsafe code, dependency, schema, command, or RT callback operation.

The regression `pitched_streaming_reload` failed before repair with a maximum sample difference of 0.38743827. After repair, four distant sections agree within 1e-6. A real 191-second persisted project also agrees with its resident rendering within 9.4662727e-7 after gain. See ADR-0101 and `pitch-reload-native-confirmation.json`.

### Spectrum summaries could hide parts of the song

The previous summary measured only the last window, combined stereo into mono, used unnormalized power, and omitted upper bins. Whole-file, channel-independent, Hann-normalized one-sided power now covers 20 Hz to Nyquist. Antiphase stereo remains visible. Six regression tests cover calibration, stereo, upper frequencies, and whole-file weighting. The independent frozen MixFeatures v2 contract is unchanged. See ADR-0100.

### Real-time comparison test ignored deadline fallback

An existing test compared deadline-worker output to a newly rendered block even when the worker intentionally reused the previous block after a deadline miss. The test now separately verifies healthy output and the forced-miss previous-block behavior. The production fallback semantics are unchanged; 40 repeated test runs passed.

### Offline reset and settling require separate lifecycle and output alignment

Repeated exports of an unchanged Kontakt Strings project accumulated a different final sustain/release envelope. The proposed full activation cycle must run on the child main/control thread: the VST3 SDK marks `IComponent::setActive` UI-thread-only. The new control path pauses processing, cycles activation through the editor-host handle, publishes latency, and resumes only on success. Failure marks the child unhealthy without resuming it. A reset precedes the bounded five-second settling phase and invalidates the prepared-processor cache. Readiness warnings remain. See ADR-0102.

The first workspace gate after moving reset before settling failed the existing strict `multibus_graph_0089::offline_service_render_current_matches_render_offline_block` test. This was a production regression, not a deadline-fallback test failure. A 1024-frame warmup left cached output shape/sequence state in a path subsequently rendered in 128-frame blocks. Healthy plugin status and zero underruns did not detect the resulting delayed/silent output. Matching only the warmup frame count still left an extra 128-frame delay. The repair drains warmup output and rebases host transport/output alignment after settling without another plugin lifecycle reset. The existing strict multibus comparison now passes unchanged; an additional regression passes with a 1024-frame compiler capacity and 128-frame snapshot-render calls. Subsequent native-source and final demo acceptance are recorded below.

The earlier correct-thread native candidate prints were provisional: all measured attack windows contained energy, but a held Strings chord lost about 29 dB before its MIDI note-off in one take. Independent RT reference audio held that phrase through its note-off; a roughly 20 ms alignment uncertainty cannot explain a loss beginning about 1.81 seconds early. Attack-window activity alone is insufficient acceptance. No secondary latency-triggered activation was observed in two diagnostic exports, so that hypothesis has not been used to suppress SDK latency notifications.

### Fast exports did not select the vendor's native offline mode

VST3 initialization and processing both hardcoded `kRealtime`; AU initialization did not request `kAudioUnitProperty_OfflineRender`. File-render graphs now start separate foreign children with native offline settings while live graphs retain realtime defaults. VST3 setup and processing modes agree. AU confirms the property with readback before initialization and reports unsupported or unconfirmed fallback explicitly. See ADR-0103. AU mode confirmation precedes preset state restore; preservation after vendor state restore is an assurance gap, not a demonstrated defect. Mode selection also does not prove sample-library readiness.

Fresh native offline Strings prints preserve the final held chord at -34.696 and -34.599 dBFS, compared with the realtime reference's -35.143 dBFS. The previous candidates measured -42.669 and -66.298 dBFS in that same source window (185.9377–187.3479 seconds). The complete 20 ms envelope correlation between the two fresh prints is 0.97552, so the held-window recovery alone is not treated as whole-song acceptance. Independent analysis found positive mixed attack-window energy for all 459 note onsets, no early loss during the final 5.11-second chord, retained expected partials, and no adjacent identical nonzero 128-frame blocks. These checks cannot prove each simultaneous voice independently. Both prints have 9,303,009 frames at 48 kHz/PCM24 and only the retained vendor readiness warning. The other 14 parts have two complete native-mode prints each, with additional third prints for Acoustic Guitar, Solo Violin, and Timpani; all 6,904 mixed onset windows are positive. The source project remains unchanged.

### Offline processing failures could replay a previous block

The old offline graph used the realtime worker's previous-block fallback when a child became unhealthy or a wait failed. That could leave a nominally completed file export containing repeated audio. A checked offline result now distinguishes known pipeline priming from processing failure. Offline failures identify the instance, fail rendering, and delete the incomplete exported file; realtime deadline fallback is preserved. Regression coverage includes deliberate child loss after the first export block and partial-file removal, as well as priming and invalid output shape. The latest release has completed two full Kontakt Strings exports through this checked path. Independent analysis found each corresponding prior/checked take agrees within one PCM24 code, with full 20 ms envelope correlation above 0.999999999999. Latest checked take 2 is used in the demo. Take 1 versus take 2 retains the 0.97552 heuristic flag; note-on, held-note, partial-band, and active-repeat checks are recorded separately in `worker-final-audio-audit/checked/checked-strings-comparison.json`.

### Prior realtime stem cropping removed source attacks

Wild Fanfare and Midnight Runaway's Kontakt source STEMs used a paced Null-backend RT callback capture, not hardware-device capture. The bounce helper cropped to a synchronization blip and unconditionally zeroed the first 40 ms. Three Wild Fanfare brass parts and Midnight Runaway Piano have MIDI notes starting at zero, so this processing also removed their source attack beginnings. Existing pass selection checked flanked exactly-zero gaps, but discarded the nested capture stdout and did not retain dropped-sample or per-plugin underrun counters. Portable replay and master-output device checks validate those printed files' playback; they do not repair or establish their original source completeness.

Eight parts have now been reprinted twice on the exact offline timeline without a blip, arbitrary crop, or forced zeroing. Every measured source attack window is positive. Existing mix automation and stock chains are retained for the subsequent balance check. Previously delivered versions are preserved as provisional artifacts until these revised source parts pass final verification.

### Midnight Runaway Drums was silent without AU main-loop servicing

Two complete native-mode project exports and paced Null-backend realtime probes were silent for both the saved project preset and the original library preset. The realtime probes had zero xrun, drop, and per-plugin underrun deltas; healthy callback processing is therefore insufficient audio acceptance. Source mute, solo, clip gain, fader, sends, MIDI channel, and note placements are valid. The first note is key 36 on channel zero at 5.53846 seconds.

Direct native AU probes of the exact saved preset produce audible-range samples for keys 36 and 38. State loading and reset alone did not explain the failure. Immediate notes worked, but notes following silent processing could return successful MIDI/render calls with zero output. Moving MIDI into an AU PreRender callback did not repair the observed silence; output flags and buffer pointer checks also did not explain it. The cause was established by the controlled main-loop comparison below. MIDI offsets, sub-block scheduling, and the original instrument were preserved.

The retained old Drums WAV has positive 100 ms mixed activity windows for all 1,976 source notes and no one-second bin containing a source onset with RMS below -80 dBFS. The only long exact-zero interval is the leading rest, ending 2.83 ms after the first MIDI onset. There are no repeated active blocks at 128/256/512/1024 frames. Its few over-unity float values are not flat-topped clipping; the shipped AAC decoded as float peaks at 0.67034 with no over-unity samples. Mixed-track activity cannot establish individual simultaneous drum voices. See `worker-drums-old-audit/old-stem-audit.json`.

### AU main-loop servicing stopped without an editor

A continued-render worker plus a serviced main CFRunLoop restored the exact Drums preset; waiting or resetting alone did not. The production AU child serviced its main loop only while an editor was open, whereas the VST3 child serviced it on every control-loop iteration. A private child with only unconditional AU main-loop servicing restores both the saved project state and the original library preset. A clean current-child control gives zero over eight seconds; the patched child gives peak/RMS 0.78147/0.03392 and 0.66182/0.03346 respectively. All four clean runs have zero plugin-underrun/xrun/drop deltas and no backend events. This is paced Null-backend vendor evidence, not physical-device evidence. The permanent repair pumps the child's non-RT main/control loop; MIDI offsets, AU state semantics, and the audio worker are unchanged. The permanent binary also passed the same controlled comparison. See `2026-10-04-au-child-main-run-loop-pump.md`.

Two complete 240.5-second Float32 prints contain positive mixed onset windows for all 1,976 source notes, no internal long exact-zero intervals, and no qualifying repeated active callback blocks. Their overall RMS differs by 0.0046 dB; 20 ms envelope correlation is 0.99787. Float32 preserves transient headroom above unity; preliminary clipped PCM24 diagnostic prints were rejected. Take 6 was encoded as AAC with the existing -4 dB gain and no crop or shift. Its decoded peak is 0.67862 (-3.3675 dBFS), with no nonfinite or over-unity samples. All 1,976 mixed onset windows remain positive after AAC encoding; isolated probes also confirm rare keys 37, 46, and 48. Simultaneous voices are not individually identified by the mixed-window test. Evidence is `worker-native-other/midnight-drums-float32-quality-audit.json`, `midnight-drums-rare-key-float32-probes.json`, and `native-drums-assembly/final-aac-audit.json`. The original source-project SHA-256 remains `e71e0d3abe058fed38e6bebb672b3c07ac8880a2680f7c2a1a25f30f7d51bf73`.

### Bus STEM exports returned the complete mix

An independent stock-only Kaleidoscope solo export produced correct distinct source tracks, but its three bus exports were nearly identical to the complete master (correlations 0.999985–0.999994). The existing exporter soloed the selected bus while initial graph compilation only considered Audio/MIDI tracks when detecting source solo. This is a separate export defect, not a missing source-instrument STEM. The repair processes the normal upstream graph, selects the requested bus return at the master input, and retains the master chain. Selection is a per-call offline argument; realtime rendering keeps its normal sum. Source-track solo/send behavior is preserved. The regression failed before the repair (0.9999695 rather than the expected 0.25), then passed after it. Real stock-only demo bus exports are now distinct and nonzero: Drum Room peak/RMS 0.01749/0.001439, Chamber 0.03458/0.003092, Hall 0.09620/0.008230, without warnings or degraded status. Full master PCM remains identical to the accepted master.

### Fast unpitched source-STEM exports could miss the streaming ring

Four source STEMs differed during their first ten seconds despite unchanged media hashes and exact full-master replay. A 256-frame read-ahead ring, prefilled far from a requested offline clip, reproduces 128 missed samples and an entirely silent block. The resident-media reference is nonzero. Offline clip rendering now reads the complete mapped/resident sample slice on the non-RT path; realtime playback retains its finite streaming-ring behavior. The regression has zero misses and exact PCM equality after repair. This is separate from pitched-media precompilation. There is no added RT I/O, allocation, synchronization, or unsafe code. See ADR-0104. Evidence is `worker-final-package-v2/offline-streaming-before.log` and `offline-streaming-after.log`; fresh real source-STEM repetition is recorded separately.

## Kontakt export observations

The original Kaleidoscope project uses 15 Kontakt instruments. Its source SHA-256 remains `51a91445e12b4d584d913689b097ad4a8e3cccebbcde3a0528ab70e66ad60cc8`.

Root-note warmup alone was insufficient: some drum keys initially produced silence and subsequently sounded after repeated triggers. New prints warm every distinct source key, check positive attacks, capture a real source phrase, and compare independent full-length renders. Readiness warnings are retained; observed audio does not imply a vendor SDK readiness guarantee.

Repeated key probes with positive controls found 63 Celesta notes, 35 Nylon Guitar notes, and one Harp note outside their loaded preset's playable range. Repairs use the same Kontakt presets one octave lower, then stock audio pitch of +12 semitones, original stock EQ/fader/pan, and overlays limited to the missing notes. Existing valid notes and the original project remain intact. No stock replacement instrument is shipped.

Health counters are read from each track's `plugin_health`, not a top-level field. Historical counters can include stopped graph initialization; acceptance requires observed available status and zero underrun delta during the capture, zero engine xrun delta, and zero dropped capture samples. Old reports that did not inspect per-track health are marked unverified.

## Four factory replays before source STEM revision

All four were recreated with `FLOAT_DISABLED_PLUGIN_BACKENDS=all`, exported without warnings or degraded status, and matched their accepted complete master sample-for-sample (maximum difference 0). React snapshots matched backend revision, track IDs, clip counts, and sample rate. Captured frontend console output contained no errors.

| Demo | Tracks / clips | Integrated LUFS | LRA | True peak dBTP |
| --- | --- | ---: | ---: | ---: |
| Trailblazer Rush | 18 / 134 | -12.2 | 3.1 | -1.5 |
| Wild Fanfare | 15 / 12 | -11.3 | 2.9 | -1.6 |
| Pixel Lanterns | 12 / 58 | -14.7 | 5.6 | -1.4 |
| Midnight Runaway | 14 / 27 | -12.3 | 3.4 | -1.6 |

True peak/loudness use independent FFmpeg `ebur128=peak=true`. Wild Fanfare's relative 20–60 Hz energy decreased from approximately 60% to 35%, making the bass less dominant. Stock template files were regenerated from CommandBus-edited projects rather than patching project state directly.

Evidence includes `{id}-final.wav`, `{id}-final-metrics.json`, `{id}-final-loudness.log`, `{id}-final-state.json`, `{id}-final-ui.png`, and `four-demo-ui-confirmation.json`.

All four also passed actual master-output capture at two representative sections each. Persisted and live project clocks were 48 kHz; the device ran at 96 kHz with the backend resampler and an observed 1024-frame callback. Eight approximately 8.05-second stereo captures had zero xrun/drop deltas and no exactly silent frames. Compared with the full offline masters, 100 ms RMS-dB envelope correlation was 0.980–0.998, maximum RMSE 0.43 dB, and mean RMS difference within 0.05 dB. All track-level external plugin health lists and media issues were empty. This is representative-section device evidence, not an assertion of complete-song device capture. See `worker-final-rt/rt-acceptance-final-four-valid.json`.

## Revised external-instrument demo replays

All three revised templates were instantiated in fresh projects with all external backends disabled. Their complete exports matched their accepted updated masters exactly (maximum sample difference 0), with no export warnings or degradation. React snapshots matched all track IDs, clip counts, 48 kHz sample rate, and revision zero; the console had no errors. The verified manifests/media were copied to the production factory resource tree. Evidence is under `accepted-v2/`.

| Demo | Tracks / clips | Integrated LUFS | LRA | True peak dBTP |
| --- | --- | ---: | ---: | ---: |
| Kaleidoscope Caravan | 19 / 15 | -15.1 | 4.8 | -1.4 |
| Wild Fanfare | 15 / 12 | -11.3 | 2.9 | -1.6 |
| Midnight Runaway | 14 / 27 | -12.3 | 3.5 | -1.7 |

Independent source-track solo analysis found no unexpected silence or clipping in Kaleidoscope's 15 distinct parts. Its bus exports are excluded because of the defect above. Solo outputs include the master chain, so they are not a linear decomposition. The brass part's quieter chorus level agrees with its sparse supporting held chords; a global boost is not justified by the measured level alone. Low-frequency overlap remains a listening consideration, not a numerical proof of masking. See `worker-kaleido-mix-audit/review.md`.

## Quality gates completed

Formatting, workspace Clippy, complete workspace tests, Miri, and the release build passed after the native-mode and checked-offline repairs. Logs are `fmt-final-failclosed.log`, `clippy-final-failclosed.log`, `workspace-tests-final-failclosed.log`, `miri-final-failclosed.log`, and `release-build-failclosed.log`. Agent acceptance also passed on that release (peak 0.5, 48,384 frames, discontinuities zero), and all 15 backend-absence combinations passed; logs are `agent-accept-failclosed.log` and `plugin-degrade-failclosed.log`. These historical gates preceded the bus-STEM, AU main-loop, and unpitched streaming repairs; the final source gates below supersede them. The bus repair has since passed float-engine tests, targeted Clippy/formatting, and release compilation (`release-build-bus.log`). The SDK bridge is compiled, but the AGain fixture test explicitly skipped because its example bundle is absent. Native Kontakt evidence is recorded separately.

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace -- --test-threads=1`, including golden renders and the media/exporter regressions
- `npm ci`, `npm run build`, `npm test`: 55 Vitest files / 560 tests plus nine sidecar tests
- Release desktop, tools, plugin sandbox, and plugin binaries rebuilt after repairs
- `scripts/agent_accept.sh --bin-dir target/release --work tmp/demo-audit-20261003/agent-accept-final --keep`: passed
- Plugin backend absence matrix: 15 combinations passed
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`: passed
- Existing 34 packaged AAC STEMs and corresponding source/selected RT WAVs: no nonzero repeated callback blocks detected at lags 128/256/512/1024 frames. The final independent audit now covers all 34 production AAC STEMs, including the revised Kaleidoscope material: full decoding, matching staged/production hashes, no nonfinite or clipped samples, no qualifying internal exact-zero gaps, and no qualifying adjacent repeated nonzero blocks at any of those four lags (`tmp/worker-final-aac-audit/summary.json`).

The shared-memory layout is unchanged; native mode selection uses the existing FFI boundary, and pitch preparation is non-RT. All five standalone projects in `~/Music/Float Demos/2026-10-04-verified/` now pass complete reopen/export comparison with all external backends disabled: frame counts match and maximum sample difference is zero. Every project.json is unchanged after the check. The earlier signed app bundle also instantiated all five templates and rendered complete masters with exact PCM equality. It predates the final AU/unpitched-streaming repairs and replacement Drums; final bundle and device checks are recorded separately. GitHub Actions have not been run for these unpublished local changes. Numeric/automatic evidence is not a claim of human listening review.

Verified masters and standalone projects for the four completed demos were copied to `~/Music/Float Demos/2026-10-04/`. Discovery metadata, recovery locks, and derived caches were excluded. All referenced media are project-local. Each copied project was reopened with all external plugin backends disabled and its complete export matched the delivered master sample-for-sample (maximum difference 0).

The latest bus-repair gates pass workspace formatting, strict workspace Clippy, all workspace tests, Miri, frontend tests (55 files / 560 tests plus nine sidecar tests), agent acceptance (peak 0.5, 48,128 frames, zero discontinuities), and all 15 plugin-absence combinations. Logs use the `*-final-bus.log`, `agent-accept-bus.log`, `plugin-degrade-bus.log`, and `frontend-tests-final.log` names. Local packaging uses `APPLE_SIGNING_IDENTITY=- npm run bundle`; a plain unsigned build could launch headless but failed bundle resource-seal verification. The ad-hoc signed build passes `codesign --verify --deep --strict`; this is not Developer ID or notarization acceptance. An old generated app directory contained an unrelated stale floatctl, so the final bundle is built from a freshly cleared generated app directory. The backup of the earlier generated package is retained under the audit directory.

Live stock-only bus-STEM exports now produce three distinct nonzero returns with no export error/warning/degradation: Drum Room peak/RMS 0.01749/0.001439, Chamber 0.03458/0.003092, Hall 0.09620/0.008230. Full mix remains PCM-exact to the accepted master. Eleven source STEMs match the prior baseline exactly. Four had differing initial samples but exact matching PCM after ten seconds with identical media hashes. This was reproduced as an offline read-ahead-ring miss and repaired as described above; the final repeated source-STEM check is recorded separately.


## Final source and asset set (v3)

The final source passes `cargo fmt --all -- --check`, strict workspace Clippy,
`cargo test --workspace`, the specified shared-cell Miri gate, release compilation,
agent acceptance (peak 0.5, 48,128 frames, no discontinuities), and all 15
plugin-absence combinations. Logs use `*-final-streaming-au.log`. The latest
frontend gate remains 55 Vitest files / 560 tests plus nine sidecar tests;
there were no subsequent UI source changes.

All five v3 templates were created and reopened with every foreign backend
disabled. Their complete 48 kHz/PCM24 exports match their accepted masters exactly.
React/backend track IDs, clip IDs, revision zero, and sample rate agree; console
errors are zero. Source masters have no clipped/nonfinite samples or unexpected
internal silent gaps. The verified replacement Drums AAC is now in the production
factory tree; all 39 demo manifest/media files match staging by SHA-256.
Evidence: `accepted-v3/{id}-final-replay.json`, `five-ui-confirmation.json`,
`production-assets-applied.json`, and `{id}-metrics.json`.

| Demo | Integrated LUFS | LRA | True peak dBTP |
| --- | ---: | ---: | ---: |
| Kaleidoscope Caravan | -15.1 | 4.8 | -1.4 |
| Trailblazer Rush | -12.2 | 3.1 | -1.5 |
| Wild Fanfare | -11.3 | 2.9 | -1.6 |
| Pixel Lanterns | -14.7 | 5.6 | -1.4 |
| Midnight Runaway | -12.3 | 3.4 | -1.7 |

The first four complete v3 masters remain PCM-exact to v2. Midnight Runaway
uses the newly printed original Drums, with overall RMS changing by +0.0073 dB.
Independent FFmpeg loudness/true-peak results remain within the established mix
headroom. Its source preset, MIDI placement, stock processing, and -4 dB STEM
normalization are retained; round-robin source-render differences are not treated
as an alignment error or removed by arbitrary trimming.

No-SDK VST3 stub compilation now matches the process-mode argument of the SDK
path. Eleven no-SDK tests and strict VST3 Clippy pass, as does a no-SDK Linux
sandbox all-targets check. Optional sandbox builds with no child features,
VST3-only, and AU-only compile and produce unit-test executables after feature
guards were restored. Some optional feature configurations report unused-helper
warnings; only the default-feature strict workspace Clippy gate is claimed.


The final standalone set is saved under
`~/Music/Float Demos/2026-10-04-final/`, including five self-contained projects,
48 kHz PCM24 masters, and verification metadata. Every final copy was reopened
with all foreign backends disabled and exported in full: all five are PCM-exact
to the delivered masters, with no export errors/warnings/degradation or plugin
health rows. Project JSON hashes remain unchanged. Runtime caches/discovery and
session locks are excluded. Earlier `2026-10-04/` and `2026-10-04-verified/`
delivery trees are unchanged by SHA-256 snapshot comparison. Evidence is
`worker-standalone-final/verification-summary.json`.


A final AU-main-loop host key-range recheck keeps the same saved Kaleidoscope
presets. Celesta 73–84 and Harp 95 remain digitally silent before the positive
control, with positive controls afterward. Celesta's two plugin underruns arose
in silent playback before the target notes and did not increase through their
windows; Harp has zero delta. Nylon 80/81/83 remains silent while key 60 is
positive, but one underrun occurred before its first note and another between
that first note and capture completion. That later event is not attributed to a
specific note. These are paced-Null probes, not physical-device measurements or
a vendor sample-readiness guarantee. The same-preset octave rescue remains in
the accepted STEMs. Evidence: `worker-native-keyrange/keyrange-audition-group-first-v2.json`
and `nylon-health-timing-retry.json`. Counter names refer to plugin underruns,
including AU, rather than a VST3-specific counter.


After the unpitched streaming repair, two independent fresh factory runtimes
exported the 0–12-second loop range as 18 STEMs each. All 18 corresponding
PCM payloads match exactly. The first range's Drum Room is expected to be silent:
its first event is at 12.6743125 seconds. A fresh 12–24-second range confirms
that return starts at range offset 0.6743125 seconds; all three bus returns are
nonzero and pairwise PCM-distinct, with no clipping. These are stock-only
release runtime exports with asynchronous completion checked. They establish
repeatability for the tested ranges, separately from full-master PCM acceptance.
Evidence: `tmp/demo-audit-20261004/worker-streaming-offline-repeat/bus-window-report.json`
and `streaming-offline-repeat-report.json` in that directory.


## Final signed bundle acceptance

`APPLE_SIGNING_IDENTITY=- npm run bundle` completed from a fresh generated app
directory after all source fixes and final factory assets. The previous generated
app/DMG are preserved under `pre-v3-bundle-backup/`. Deep strict signature
verification passes; this is an ad-hoc signature, without Developer ID,
notarization, or Gatekeeper acceptance. The new DMG passes `hdiutil verify`.
The earlier read-only DMG mount attempt was blocked by the host; no mounted-image
launch acceptance is claimed. `/Applications` has not been overwritten.

The actual new app executable, launched directly without a factory override,
enumerates and instantiates all five templates with all foreign backends disabled.
Its complete 48 kHz PCM24 exports are bit-exact to all five v3 masters, with
no export errors/warnings/degradation. All packaged factory paths and hashes
match the product source tree. Evidence: `worker-final-package-v3/package-acceptance.json`,
`codesign-v3.log`, `bundle-v3.log`, and `dmg-v3-verify.log`.

Signing changes complete Mach-O file hashes. Isolated copies normalized by
removing signatures confirm that packaged CLI, bare host, and nested host payloads
match the current release binaries. The packaged desktop's `__TEXT,__text`
section is identical to the current release executable; complete-file differences
are retained rather than reported as hash equality. Actual packaged execution
and full audio comparison establish the demo acceptance independently.
Evidence: `bundle-v3-normalized-check/report.json` and `desktop-sections.json`.

The final production AAC audit covers 34 assets: 33 are unchanged by SHA-256
from the previous complete decode audit, and the replaced Drums uses its new
decode audit. Finite/clipping/internal-gap/active-repeat failures are zero.
The historical 14 candidate AAC comparisons have no matching final asset hashes
and are not used to measure current shipping files. Evidence:
`worker-final-aac-v3/summary.json` and `tmp/worker-final-aac-audit/checkpoint.json`.


## Final representative hardware acceptance

All five final demos were created in fresh scratch projects and captured at two
representative sections each with every foreign backend disabled. The actual
system-default hardware backend is running at 96 kHz / 1024 frames, resampling
saved/live 48 kHz project clocks. All ten roughly eight-second captures have
finite stereo audio, zero exact-silent frames, zero full-scale/clipped samples,
zero engine xrun delta, and zero capture drops. Media issues, foreign effects,
and reported plugin health events are absent. Release fingerprints are unchanged
before/after; only owned runtimes were started/shut down and isolated settings
were used. Other users' no-audio sessions were left alone.

The original 100 ms RMS-dB envelope search uses a 10 ms offset grid; correlations
are 0.97388–0.99878, maximum RMSE 0.47214 dB, and mean level differences are
within 0.035 dB. Pixel's chorus is the weakest coarse comparison. Rechecking
that same captured WAV near the coarse optimum at single-sample offsets gives
+77.75 ms alignment, correlation 0.978479 and RMSE 0.430622 dB, compared with
+80 ms / 0.973881 / 0.472136 dB on the coarse grid. Mean RMS difference remains
+0.008 dB. Finer alignment explains part of the difference, but a small residual
remains; no threshold was relaxed and no missing-sample cause is inferred from
this diagnostic. The earlier observed 0.980–0.998 range was a previous run's
measurement, not a newly adopted acceptance limit.

These hardware checks are representative-section evidence, separately from
complete-song deterministic offline exports and original-instrument onset/sustain
checks. They do not constitute a complete-song hardware capture or human listening
review. Evidence: `rt-updated-five/rt-acceptance-project48-v2-summary.json`,
`rt-acceptance-project48-v2.json`, and `pixel-chorus-alignment-refinement.json`.


## 明示的96 kHz設定での起動不具合（2026-10-04追補）

上記の最終device確認はsample_rate=None / default device / callback1024の条件だった。ユーザーのUR22C / explicit96000 /512でUUID proxyをin-place変換する起動不具合を見落としていた。旧48k参照の保持・atomic公開・verified-original recoveryを修正し、実際の破損projectの復旧と更新済みinstalled appでのnative起動・再生を確認した。詳細と新しい5曲の96k起動・reopen/full-PCM一致は[専用レポート](2026-10-04-demo-rate-proxy-startup.md)に記録する。

## 96 kHzでの後半無音と波形ずれ（2026-10-04追補）

前回追補のfull PCM一致は48 kHzで再openした条件であり、96 kHzのまま全曲が再生される証拠ではなかった。96 kHz起動時のCore source範囲変換漏れを修正し、5曲を96 kHz graphのまま全曲export・96 kHz保存再openで再検証する。実機全曲と波形coverageを含む結果は[専用レポート](2026-10-04-resample-source-window.md)を参照。
