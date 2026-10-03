# Windows live VST3 preset capture, 2026-10-03

## Reproduction and cause

Tested in `floatAIDAW-wt-livecap`, `codex61/live-preset-capture`, with the
integrated capture-recovery, UI connection proxy and instrument-role changes.
Standalone debug custom-protocol GUI, isolated configuration per project,
48 kHz stereo / 256 frames paced NullBackend, 120 BPM, one MIDI track,
two-bar held chord (MIDI 48/55/60, velocity 110). No physical audio device.
Native windows belonged only to this worktree; no sibling windows were operated.

Selecting Bassy Circuit in Massive X's vendor browser produced sound, but Save
left `state_ref: null`, capture incomplete and callback-derived overrides.
Baseline RT: 195,072 frames, peak 0.389434904, RMS 0.126618415, dropped 0,
non-finite 0. A later state query was revision 61 and still incomplete.
The capture diagnostic was `active=2 uncertain=false pending=true close=false
published=878 read=874 restores=0`. Close returned
`plugin editor could not be closed`.

The two open gestures were parameters 20/21 (Morpher X/Y), automatable flags 1.
Massive X's Animator emitted explicit Begin and continuous Perform without End.
The prior orphan/bare-value recovery did not classify them as vendor state.
The consumer therefore treated animation as an unfinished user edit. Capture
required gesture settlement forever. The sidecar logged editor_close success in
9.520 ms, while the parent close batch reported dropped=2 and a pending close
boundary. The old supervisor's early overflow-recovery branch also skipped
WindowClosed; its external acknowledgement could not settle that boundary and
the host reported close failure despite the vendor view having closed. The
protected rollback/error paths were inspected, but a missing-override rollback
was not independently established as this baseline close's cause.
Spontaneous window disappearance was not independently reproduced in this run;
the unsafe supervisor branch was inspected and covered with no-force-close tests.

Post-fix diagnostics aggregate vendor notifications at up to 165 events/second
in the final new-project run and 159/second in its reopened run. The persistent
restart mask was 20 (SDK parameter values/titles); upper host handshake bits were
excluded from SDK interpretation. Vendor activity continued through successful
saves. Diagnostic output is opt-in and executed on the parent control side.

## Change and contract

See the 2026-10-03 amendment to ADR-0095; no new ADR number was allocated.
Windows native input dispatch and held foreground UI input identify protected
user gestures. A vendor restart fences the preset browser's input generation,
so animation initiated by that click remains external. A later input can promote
an animated parameter to a new protected gesture. An already protected Begin
remains protected across restart until its End is committed or rolled back.
Other platforms retain their previous input attribution.

The sandbox adds distinct vendor/protected sequences and an active-user counter.
Vendor-only callbacks may continue while getState samples a full blob. Protected
callbacks, restores, unacknowledged user values and malformed user boundaries
still fence capture. Vendor-only ring loss does not discard a tracked user
gesture or its End. Vendor callbacks after WindowClosed do not poison close.
An old failed supervisor is reaped without returning its stale error on every
subsequent open; uncertainty still protects unproven state.

The existing CommandBus maintenance transaction stores the authoritative blob,
atomically clears superseded overrides and preserves its history fencing.
Captured vendor sequences are acknowledged so a settled stream does not keep
requesting override removal. No schema, RPC, dependency or audio callback change.
Both parent and sidecar must be rebuilt because the fixed mapping adds 24 bytes.
The Windows FFI guard is thread bound with SAFETY comments in the existing
allowed adapter; Windows input APIs run only on the controller's UI thread.

## Real plug-in results

All launches inherited the tool process's context via Start-Process, with a
consistent isolated FLOAT_CONFIG_DIR across save/reopen. No Explorer-parent or
breakaway launch and no Native Access configuration edits. The packaged
LOCALAPPDATA redirection noted in the earlier investigation was not independently
remeasured here; these results must not be generalized to a different parent.

| Measurement | Massive X Bassy Circuit | Kontakt 8 Grand Piano |
| --- | ---: | ---: |
| Initial post-fix RT peak / RMS | 0.390638441 / 0.133185416 | 0.551615655 / 0.057531826 |
| Initial RT frames / dropped / non-finite | 195840 / 0 / 0 | 195072 / 0 / 0 |
| Save duration / revision | 0.16 s / 2 | 0.16 s / 2 |
| state_ref / capture incomplete / overrides | non-null / false / empty | non-null / false / empty |
| Reopened RT peak / RMS | 0.387462884 / 0.116948105 | 0.551615655 / 0.057419341 |
| Reopened frames / dropped / non-finite | 195840 / 0 / 0 | 195840 / 0 / 0 |
| Close / subsequent open | 0.06 s / 0.03 s | 0.06 s / 0.05 s |

Massive X's saved hash at revision 2 was
`335cfd84b55a18e5614b50faabf953db205875b1ab8891d3f89e6f9c7156d622`.
Its reopened editor showed `Bassy Circuit*` while Animator remained on. Selecting
Bassy again in the newer binary also saved in 0.14 s with capture incomplete false,
empty overrides and a non-null blob at revision 13. Later animations/autosaves
change the blob/revision; the asterisk is vendor-modified state, not a default
preset fallback. Runtime metrics for that session reported xrun_count 0,
NullBackend 48 kHz/256, and plugin underruns 5 at the saved-state sample.

Kontakt loaded the factory Grand Piano through its browser from
`C:\Users\Public\Documents\Kontakt Factory Library 2 Library\Instruments\Band\2 - Acoustic Pianos\Grand Piano.nki`.
Saved and reopened hash:
`e53088f0c41b2abefbfc6304274b9c57c8967ab490216cae0744ddc4c8fb81fb`.
Both screenshots show Grand Piano. Offline renders (192000 frames) were
-22.054177 and -21.998290 LUFS, both -5.477934 dBTP, no reported silence.
The initial Kontakt load overlapped compilation and accumulated 431 plugin
underruns; reopened state had 0. These are distinct from capture dropped=0 and
are not a performance certification or a before/after optimization claim.

The final rebuilt binary was checked again after the atomic restart-fence review:
Massive X restored Bassy Circuit*, saved revision 15 in 0.16 s with non-null blob,
empty overrides and capture incomplete false, then produced 195072 RT frames,
peak 0.480681002 / RMS 0.136617422 / dropped 0 / non-finite 0 / xrun 0.
Kontakt restored Grand Piano, saved revision 3 in 0.17 s, and produced 195584
frames, peak 0.551615655 / RMS 0.057456475 / dropped 0 / non-finite 0.
Its preview was -22.054177 LUFS / -5.477934 dBTP with no silence regions.
Both final sessions passed close/open/close (0.06–0.08 s) and shut down.
The final Massive X preview remained completely silent, so that acceptance
condition remains unmet. Final screenshots are `final-restored-editor.png` in
each run directory. Later animated changes after the last explicit Save were
discarded on test shutdown, as reported by the shutdown RPC; the saved blobs and
previous autosave artifacts were retained.

## Evidence and reproduction commands

Ignored local artifacts are under `tmp/livecap/{before,verified-mx,final-mx,kontakt}`.
Relevant screenshots: `final-mx/saved-editor.png`, `final-mx/latest-saved-editor.png`,
`kontakt/saved-editor.png`, `kontakt/restored-editor.png`. Waveforms and numeric
JSON are adjacent. Project data, images and logs are not committed.

The allowed investigation driver was copied to `tmp/livecap/drive.py` and uses
this worktree's floatctl via FLOAT_BIN. It applies one add_track / insert_effect /
add_clip Batch with the two-bar chord. Equivalent steps:

```powershell
# Set SDK, reference bundles, FLOAT_REQUIRE_VST3_SDK=1 and own FLOAT_PLUGIN_HOST.
# Build frontend and custom-protocol desktop/host; isolate FLOAT_CONFIG_DIR.
# Start-Process float-desktop.exe --project P --new-project --no-audio
#   --non-interactive --automation --automation-http-port 0
#   (redirect stdout/stderr to files; omit --new-project on reopen).
floatctl --project P start_plugin_scan '{}'
floatctl --project P get_plugin_scan_status '{}'
floatctl --project P apply_batch '<held-chord batch>'
floatctl --project P open_plugin_editor '<instance_id>'
# Select the preset with real input in this instance's vendor window.
floatctl --project P capture_start '<path and sample_rate:48000>'
floatctl --project P transport_control '<seek 0, then play>'
# Stop after four seconds, capture_stop; read peak/rms/dropped/non_finite.
floatctl --project P save_project '{}'
floatctl --project P state
floatctl --project P close_plugin_editor '<instance_id>'
floatctl --project P shutdown '{}'
# Reopen, inspect preset name, repeat capture and render_preview 0..192000.
```

## Validation and remaining limits

Regression coverage: 5000 vendor Begin/Perform/End parameter transitions through
the SDK handler; 3000 bare animated frames; restart during an open editor;
user gestures during vendor streaming, same-parameter promotion, commit ack,
ring overflow, close/reopen and authoritative blob commit/override clearing/reload.
Two initial stream/protected-gesture tests failed before the fix.
Final local gates passed with STEINBERG_VST3_SDK_DIR, all four SDK reference
bundle variables, FLOAT_REQUIRE_VST3_SDK=1, and this worktree's debug sidecar:

| Gate | Result / local log |
| --- | --- |
| cargo fmt --all -- --check | pass, `tmp/livecap/fmt-check.log` |
| cargo clippy --workspace --all-targets -- -D warnings | pass, `tmp/livecap/final-clippy.log` |
| cargo test --workspace -- --test-threads=1 | pass including doctests, `tmp/livecap/verified-workspace-tests.log` |
| Desktop / engine / sandbox library tests | 128 / 101 / 65 passed; one hardware-dependent sandbox test ignored |
| VST3 library / gesture-contract tests | 17 / 3 passed with SDK required; gesture probe includes the burst/stream cases |
| cargo +nightly miri test -p float-engine --target-dir target/livecap-miri --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact | 1 passed, `tmp/livecap/miri.log` |
| npm ci; npm run build; npm test (apps/desktop) | pass; 525 Vitest + 9 bundle tests, `tmp/livecap/npm-{build,test}.log` |
| custom-protocol desktop, float-plugin and sandbox binaries | pass, `tmp/livecap/reviewed-build.log` |

Training requirements were installed into this worktree's training_venv and put
on PATH for workspace ONNX fixture tests. An initial workspace run reached a
doctest E0463 dependency-resolution failure while another Cargo build was active;
serial reruns, including the final source, passed. Normal MSVC link builds emitted
the existing localized linker-stdout warnings; Clippy passed with -D warnings.
The frontend build retained its existing large-chunk warning. No lint suppression
or test thresholds were added. Ignored tests were not counted as successes.

Massive X offline readiness remains unresolved: final-run saved and reopened
192000-frame previews were fully silent (-120 dBTP) even when RT was non-silent.
An earlier post-fix retained-instance retry produced -17.960799 LUFS /
-8.946477 dBTP after an initial silent preview. Thus authoritative preset restore
is verified; dependable cold offline sound is **not** verified. This result must
not be hidden by only reporting the successful warm retry.

Real macro drag attempts did not yield an independently confirmed protected
callback/Undo transaction; the deterministic SDK/sandbox/service tests are the
evidence for that contract. Vendor asynchronous/accessibility changes without
host-observed input remain opaque state without a promised parameter Undo entry.
getState still has its existing 90-second vendor deadline. The standard Windows
shared-cell Miri gate passed. No physical-device, release, macOS WKWebView,
long-duration or hosted Actions validation was performed. No push was requested.
