# Windows Massive X loading and Kontakt audio investigation

Date: 2026-10-02 (JST). Worktree: `floatAIDAW-wt-mx-load`, branch
`codex61/mx-load`, starting revision `8044420`. This is development verification,
not a music-production log.

## Result and confidence

Massive X is **not universally unable to load on this machine**. In the unchanged
Float host, selecting Bassy Circuit in the native editor eventually removed the
spinner and produced real audio. However, initialization, reliable full-state
capture, and offline restoration are still unresolved. The earlier SDK
editorhost reproduction does not establish that Float has no contributing bug:
it used the same machine and potentially the same inherited Windows application
environment. No experimentally established host fix was found, and no runtime
code change is retained.

Kontakt 8 loaded the installed factory Grand Piano, produced non-silent RT and
offline audio, and restored the instrument and audio after project reopening.
The prior report's statement that Kontakt sound was untested is superseded by
the measurements below.

## Conditions and evidence locations

- Windows 11, 150% display scale; debug desktop and plug-in host built in this
  worktree, not reused from another worker. Standalone frontend served through
  `float-desktop/custom-protocol`; no Vite server was started.
- One MIDI track, one instrument, notes 48/55/60, velocity 110, two bars at
  120 BPM; project and capture at 48 kHz, stereo. The paced Null backend used
  256-frame callbacks. This tests real engine/sandbox processing, not physical
  audio-device playback. Offline range: samples 0..192000.
- All project setup used `apply_batch`; transport, capture, save, editor and
  shutdown operations used the existing automation commands. No manifest was
  edited directly. Every run used its own project/config directories.
- Local artifacts are under `tmp/mx-investigation/` in this worktree and are
  deliberately excluded from Git. Useful subdirectories: `minimal`, `normal`,
  `after-na`, `kontakt`, `real-environment`, `normal-registration-after`,
  `pchk-normal`, and `pchk-normal-after-na`.
- Read the original reproduction at
  `C:\Users\yuyam\dev\floatAIDAW\tmp\vst-win\codex-mx-report.md` before this run.
  Its ConnectionProxy/STA experiments were not repeated or adopted here.

## NI installation and environment

Read-only registry inspection found `HKLM\Software\Native Instruments\Massive X`
with InstallDir `C:\Program Files\Native Instruments\Massive X\`, ContentDir
`C:\Program Files\Common Files\Native Instruments\Massive X`, and ContentVersion
1.6.0. The installed plug-in is 1.7.1. The content directory contains 64 `.nksf`
presets, 158 `.mxwt` wavetables, and 152 noise WAVs. Agonic Drone and Bassy Circuit
exist (31,838 and 33,336 bytes respectively). Registered wavetable/noise paths in
the populated content database had no missing files; SQLite `quick_check` passed.

Native Access was opened only to inspect its library. Both tool-launched and
ordinary Explorer-parented Native Access showed Massive X 1.7.1 installed, while
**Massive X Factory Library 1.5.6, 129 MB, still showed Install**. The separate
factory-library product is not installed; this does not mean the bundled 64
presets are absent. No Install/Update/Repair button, login, account, activation,
agreement, service, or registry change was performed. Normal application startup
did refresh NI's own product cache, so startup is a confound, not a read-only
snapshot of frozen runtime state.

There are two distinct NI filesystem views on this desktop:

| Launch context | Actual Massive X database view | Observation |
| --- | --- | --- |
| Tool subprocess inherited from the desktop app | `%LOCALAPPDATA%\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Local\Native Instruments\Massive X\` | Content DB had activated Factory Content 1.6.0.0; completed folders; 216 sound-info rows. Bassy Circuit could produce audio. |
| Explorer-parented breakaway process | `%LOCALAPPDATA%\Native Instruments\Massive X\` | Initially content DB 45,056 bytes with zero expansions/folders; preset DB 8,192 bytes with zero sound-info rows. Native UI showed No results found and loading; audio remained zero. |

The actual file paths above were obtained by duplicating disk-file handles and
calling `GetFinalPathNameByHandle`, not inferred from environment strings.
`LOCALAPPDATA` still named the conventional AppData directory, and
`GetPackageFullName` returned `APPMODEL_ERROR_NO_PACKAGE` (15700), so neither check
alone detected this filesystem redirection. A desktop-app breakaway policy by
itself retained the redirected view; specifying Explorer as parent and using a
second ordinary launcher escaped it. The second launcher opened its own valid
NUL/log standard handles; an earlier direct parent-switch trial had invalid
inherited handles and an unavailable plug-in, whose built-in fallback audio is
explicitly excluded from Massive X success evidence.

After subsequent ordinary diagnostics/Native Access startup, the ordinary content
DB had grown to 98,304 bytes and contained activated Factory Content and several
completed folders, but the Wavetables folder was still `scanCompleted=0`; the
small preset DB lacked `k_sound_info`. The same Bassy Circuit component-state
diagnostic still returned peak zero in that context. This is evidence of
inconsistent/incomplete NI indexing, not proof of its exact cause or of a
successful repair.

NTKDaemonService was running (PID 44296), listening on loopback ports 5146, 5563,
7865. Float's Massive X host had established connections to 5146/5563; Kontakt
also connected to 7865. `C:\Users\Public\Documents\Native Instruments\Logs\NTK\daemon.log`
contained successful Userinfo/KnownProducts responses and current logged-in
status. Earlier 18:12 cache/login errors preceded the 18:30 successful Massive X
installation/activation and do not establish a current activation failure.
Native Access startup at 22:50 refreshed KnownProducts (320 products/297
artifacts) and published ProductListRefreshedEvent. No contemporaneous log entry
identified a missing Bassy Circuit file or a specific failed wavetable.

## Host/process comparisons

The sandbox was medium integrity (8192), in a Job Object, with repository working
directory, inherited environment and redirected standard streams. Read-only
thread/context samples showed a responsive main/editor loop; ProductScan waiting
in `SleepEx`, scheduler threads waiting in `GetQueuedCompletionStatus`, DB scan
workers waiting on condition variables, and multiple vendor worker waits.
Vendor private symbols were unavailable. Nearby exported-function names with
large offsets are not reliable stack identities; these samples do not prove a
particular loader deadlock. No Sysinternals installation was made.

A temporary direct `float-vst3` diagnostic loaded/processed on its main thread,
pumped Win32 messages, drained controller notifications and retriggered held
notes. It had no Float sandbox Job Object, MMCSS worker, native editor, or private
stdout protocol. The diagnostic was removed from crate sources after testing;
its source and logs remain only in ignored artifacts.

| Experiment | Result / interpretation |
| --- | --- |
| Initial unchanged Float minimal project | RT exact zero, offline -120 dBTP; Agonic Drone spinner. |
| Breakaway policy alone | Redirected NI DB persisted; RT peak 0, 208,384 frames, zero capture drops; Bassy Circuit still spinning. |
| Correct ordinary-parent Float host | Plug-in available, 192,000 captured frames, peak/RMS 0; offline -120 dBTP; empty native browser. Removing the app context did not repair it. |
| Direct diagnostic before Native Access inspection | Packaged view: peak 0, 675,584 frames, restart flags 8. Ordinary view: peak 0, 572,672 frames, flags 8; NI ZeroMQ asserted at DLL shutdown. |
| Host-owned WSAStartup reference | One run peak 0.38668635, but controlled subsequent no-WSA run also produced 0.45887807; with-WSA run produced only about 1.49e-16. WSAStartup is **not an established loading fix**. The known NI shutdown assert is a different issue. |
| Service latency restart vs leave flags pending | Three no-cycle runs peaked about 1.486e-16; three activation-cycle runs also about 1.486e-16. No reliable recovery. The SDK documents the activation cycle for kLatencyChanged; do not bypass it based on these results. |
| Direct Bassy Circuit serialized component state, populated redirected DB | `set_state` succeeded; 337,152 processed frames, peak 0.40533814, flags 28. The installed preset payload can produce sound. |
| Same diagnostic/state in ordinary view, before/after ordinary Native Access startup | 657,024 / 626,560 processed frames; both peak 0, flags 8. Process context/NI state remain material confounds. |

The Bassy diagnostic extracted the installed NKS file's `PCHK` chunk and skipped
its four-byte NKS wrapper version before calling the existing component-state
API. This was a local read-only experiment, not a new product importer or a
committed fixture containing proprietary content. It does not prove generic
NKS interoperability.

## Actual Float Massive X measurements

After the 22:50 Native Access startup, a fresh unchanged Float instance no longer
always displayed the endless spinner. Agonic Drone nevertheless remained
effectively silent: capture peak 1.49091748e-16, RMS 1.30720160e-16; offline
reported the full 192,000-frame range as silence.

Selecting Bassy Circuit in the native editor completed loading. Screenshot:
`tmp/mx-investigation/after-na/bassy-editor.png` (preset name, active animation,
no loader spinner). Actual captures:

| Operation | Frames | Peak | RMS | Capture drops |
| --- | ---: | ---: | ---: | ---: |
| First Bassy Circuit capture | 203,520 | 0.3691367507 | 0.1063455716 | 0 |
| Subsequent capture after Save | 156,672 | 0.3727689385 | 0.0807870775 | 0 |
| Reselect Bassy after reopening | 161,536 | 0.2350159883 | 0.0119152833 | 0 |

This confirms recovery of real preset loading/audio in some live instances; it
does **not** establish Native Access refresh as its causal fix. The diagnostic
results remain intermittent and launch-context dependent.

The Bassy Save reported `plugin_state_capture_incomplete=true` and persisted
`state_ref: null` with callback-derived parameter overrides. The editor sometimes
closed itself as the supervisor rejected an unsettled boundary; a later
`close_plugin_editor` returned `plugin editor could not be closed`. Subsequent
Save did not recover the blob. Reopening therefore displayed Agonic Drone rather
than Bassy Circuit, and capture was effectively silent (peak 1.499344e-16).
Offline Bassy renders also reported full-range silence, including one numerical
noise floor around -315.54 dBTP. These are **not valid Bassy blob-restoration tests**:
the manifest had no Bassy blob. Preserve this capture failure as a separate
host-integration follow-up; the earlier report's successful closed-editor default
state capture does not cover a live preset transition.

Debug load was substantial: the final Massive X snapshot recorded 6,179 sandbox
underruns and many Null-backend resynchronizations, despite zero WAV capture
drops. No physical-device/xrun-free or performance certification is claimed.
The first post-Save live snapshot had revision 56 and unsaved callback edits;
the later reopened/closed snapshot had revision 32. Both projects had one track.

## Kontakt ground truth and complete roundtrip

Kontakt 8 standalone launched without any login/activation/agreement screen. Its
first-run Audio and MIDI Settings dialog and then its library browser appeared;
1,221 presets were visible. Only the dialog was dismissed; no licensing,
installation or NI service settings were altered. It was closed and its own
remaining shutdown process terminated at cleanup.

The installed instrument used in Float was:
`C:\Users\Public\Documents\Kontakt Factory Library 2 Library\Instruments\Band\2 - Acoustic Pianos\Grand Piano.nki`.
It was selected through Kontakt's own native browser. The loaded UI showed
Grand Piano/BAND and 35.6 MB. No missing-content or activation prompt appeared.

| Verification | Result |
| --- | --- |
| Loaded RT capture | 197,120 frames; peak 0.5516156554; RMS 0.0572332293; dropped samples 0; non-finite samples 0. |
| Save then offline render | 192,000 frames; no silence region; -20.33384261 LUFS; -5.16460956 dBTP. |
| Shut down, reopen same project, RT capture | 198,144 frames; peak 0.5516156554; RMS 0.0570854284; dropped samples 0; non-finite samples 0. |
| Reopened offline render | 192,000 frames; no silence region; -22.16635724 LUFS; -5.43540561 dBTP. |

The reopened native editor visibly retained Grand Piano; screenshot
`tmp/mx-investigation/kontakt/restored-editor.png`. Saved and restored state
reference was the same SHA-256:
`e93dd614fef1d11b3c9250b635af5d52328f9d9515d2a5e3952c44f42a361b70`.
Capture-incomplete/deferred flags were false and runtime status available.
Saved/reopened snapshots recorded 107 / 1 sandbox underruns; the restored project
had one track and revision 2. The non-identical
offline loudness is reported, not treated as bit-exact determinism. Before the
first explicit Save the preview was silent because the project still contained
the empty instrument state; that preliminary render is not counted as success.

## Reproduction and gates

Build environment for every Cargo command:
`STEINBERG_VST3_SDK_DIR=C:\Users\yuyam\dev\floatAIDAW\external\vst3sdk`.
SDK tests used `FLOAT_REQUIRE_VST3_SDK=1`, all four `FLOAT_VST3_*_BUNDLE`
variables pointing at this machine's SDK Release bundles, and `FLOAT_PLUGIN_HOST`
pointing at **this worktree's** `target\debug\float-plugin-host.exe`.

Executed successfully:

- `npm ci`, then `npm run build` in `apps/desktop`.
- `cargo build -p float-desktop -p float-plugin-sandbox -p float-plugin --bins --features float-desktop/custom-protocol`.
- `cargo fmt --all -- --check`.
- `cargo clippy --workspace --all-targets -- -D warnings`.
- `cargo test -p float-vst3 -p float-plugin-sandbox -p float-plugin -- --test-threads=1`:
  134 passed, zero failed; one ignored release microbenchmark was not applicable.

The initial frontend/desktop concurrent build failed before `dist` existed;
the ordered build succeeded. One test rebuild encountered the live host executable
lock; after stopping the owned runtimes, tests passed. These failed attempts are
retained in local logs and are not counted as successful gates.

The reusable local `drive.py` runs `apply_batch`, `open_plugin_editor`,
`transport_control`, `capture_start`, `capture_stop`, `save_project`,
`render_preview`, `state`, and `shutdown`. For example, with
`FLOAT_BIN=<this worktree>\target\debug`:

```powershell
python tmp/mx-investigation/drive.py tmp/mx-investigation/kontakt capture loaded-rt
python tmp/mx-investigation/drive.py tmp/mx-investigation/kontakt rpc save_project
python tmp/mx-investigation/drive.py tmp/mx-investigation/kontakt render saved-offline
```

GUI runs used `float-desktop.exe --project <absolute Windows path>
--non-interactive --automation --automation-http-port 0 --no-audio`, with stdout
and stderr redirected to run-specific files and isolated `FLOAT_CONFIG_DIR`.
No UI source was changed; `npm test`, full `cargo test --workspace`, Miri,
macOS Tauri E2E, physical-device tests and GitHub Actions were not run for this
documentation-only change. No push was authorized.

## Next actions and limits

1. In ordinary Native Access, the user can install the separately listed Massive X
   Factory Library, as recommended by [NI's installation guidance](https://support.native-instruments.com/support/solutions/articles/69000879981-my-massive-x-browser-is-empty).
   This is a concrete missing installation, but **not a proven cure** for the
   bundled preset loader or Float state-capture problem; no installation was
   performed during this task.
2. Retest using the same ordinary desktop launch context for Native Access and
   Float. Confirm the ordinary NI Wavetables scan completes and the preset DB
   populates; do not copy databases or edit registry entries between contexts.
   If still incomplete, provide NI support the version, content paths, scan-state
   evidence, and NTK timestamps. Opening Native Access alone did not resolve the
   ordinary diagnostic's zero output here.
3. Investigate live-preset synthetic callbacks and unsettled capture boundaries
   separately. A non-silent editor instance does not imply a durable saved blob.
   Do not claim Bassy project restoration until the manifest has a captured
   reference, capture flags are clear, and reopened RT/offline audio succeeds.
4. Do not add speculative WSA references, remove Job containment, bypass latency
   restart, or change the user's NI configuration on the basis of this run.
   The [SDK latency sequence](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical%2BDocumentation/Workflow%2BDiagrams/Get%2BLatency%2BCall%2BSequence.html)
   includes deactivation/reactivation. Exact vendor loader root cause remains
   unproven; a host contribution has not been eliminated.

All owned Float runtimes and diagnostic processes were shut down; both Native
Access sessions and the owned Kontakt standalone window were closed. No sibling
worktree process was stopped. Temporary crate diagnostics were removed; only
development documentation is committed.
