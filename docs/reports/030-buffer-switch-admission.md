# 0.3.0: runtime buffer-size admission

## Contract

Audio reconfiguration preserves transport play state. Admissible processing quanta are published only after the retained helper ownership barrier succeeds. A genuinely busy/invalid helper or an expired bounded wait still returns `PluginBlockSizeNotAdmissible { frames }`, retaining the old compiler, published generation and backend configuration. The previous repair removed implicit backend `transport.stop()` calls and added service-thread admission under the callback control-capture guard; those protections remain.

## Root cause and repair

The child loops treated `input_sequence` as a latest-wins mailbox, although input slots use queue ownership. If two callbacks published before the child ran, it selected the newer request and left the older input `READY`. Later ring reuse could not reserve that slot, so publication stopped advancing while the wrapper render cursor continued advancing. A callback freeze could not repair this history: the worker had already advanced past that request. `SandboxGainChain::poll_activation_quiesce_status_with_output` correctly reached `still_skipped` and refused the transfer. Merely waking the waiting child again would not make it process an older sequence.

The controlled public-path reproduction pauses only the test's verified native children, queues two callbacks, resumes them and then continues paced playback. Both merged `d56a1b30` and pre-doorbell `feat/0.3.0-bufswitch` at `96dba0b6` reject 128 and 512. Both diagnostics recorded skipped generation 33, watermark/completed 39 and render cursor 12800. The doorbell change is therefore not necessary to cause this refusal. A paced run without that scheduling delay can pass on the base; the failure is scheduling-dependent, not a buffer-capacity limit.

`SandboxTransport::next_pending_input_sequence` now selects the oldest published, non-retired `READY` generation after the worker's last processed sequence. The deterministic gain, multibus, MIDI-probe, VST3 and AU loops all use it. The scan is bounded by the existing eight slots, performs no allocation or locking, and excludes future staged generations. Existing slot acquisition and exact header/generation validation still precede processor work. With a frozen publication tail, the child drains the queued inputs without needing a new callback or doorbell ring.

No activation predicate, receipt certificate, IPC layout, latency capacity, host callback or admission timeout was relaxed. No new reset/rebase discards plug-in state. The 1344-sample tenant delay is separate from the fixed maximum-size IPC slots; `8 * current_callback_frames` is not its storage limit.

## Regression evidence

- `float-engine/tests/buffer_size_transport.rs`: public Music `EngineService`/`RtProcessor`, 48 kHz, Master raw latency 1344 and zero, 256 → 128 → 512 → 1024 → 256; independent 256 → 512 case; three hosted children. Tests assert committed quantum, exact subsequent position increments, adopted generation, continued playing and nonzero output, without reissuing Play after each switch.
- Each positive case owns an isolated subprocess. The helper path is checked against the test executable's same-worktree target/profile, including the higher-priority optional host-path override. On Unix the actual child PIDs and argv are checked before a bounded test-only STOP/CONT scheduling intervention. No benchmark or unrelated process is signalled.
- `inadmissible_buffer_change_keeps_previous_graph_playing` retains its deterministic real-child blocked-request refusal (128 → 64), unchanged publication and resumed old playback.
- Sandbox unit tests cover queued input draining with a fixed publication tail, clean final receipts, ring wrap, retirement and unpublished future inputs. The existing malformed/InputGap refusal tests remain unchanged.

The existing queued-note-off integration test now requires ordinary ordered delivery with zero recovered/lost/dropped/forced-release counts, while preserving the audible two-to-one held-voice assertion. Its former `recovered_blocks >= 3` assertion encoded the superseded latest-wins behavior. The genuinely unrecoverable-input release test is unchanged.

Ignored local evidence: `artifacts/bufaccept/red-suspended-child.log`, `pre-doorbell-red.log`, `red-source.patch` (including the removed diagnostic), `base-replay/` (pristine merged production replay with final test bytes), and `final-focused/` (GREEN). Earlier unforced paced GREEN and failed harness-startup logs are retained separately; they are not relabelled as behavioral RED.

## Headless acceptance

Same-worktree debug `float-desktop`, `floatctl` and `float-plugin-host`; default Music profile; null backend; actual 48000 Hz; private `FLOAT_CONFIG_DIR`; throwaway persisted project with an imported deterministic audio clip. The Master has one gain child reporting 1344 samples, or that child plus two zero-latency children. Child PIDs remain unchanged across all switches. Every row below was accepted, immediately retained `playing=true`, and produced nonzero captured master PCM (peak 0.061005–0.061035; RMS 0.042711–0.043238).

| Children | Requested / actual frames | Position before → after (samples) | Playing | Engine xrun delta | Sandbox underrun delta |
| --- | --- | --- | --- | --- | --- |
| 1 | 128 / 128 | 3072 → 5248 | true | 0 | 4 |
| 1 | 512 / 512 | 8832 → 13952 | true | 0 | 2 |
| 1 | 1024 / 1024 | 21120 → 33408 | true | 0 | 1 |
| 1 | 256 / 256 | 47744 → 52096 | true | 0 | 2 |
| 3 | 128 / 128 | 2048 → 4224 | true | 0 | 6 |
| 3 | 512 / 512 | 7296 → 12160 | true | 0 | 3 |
| 3 | 1024 / 1024 | 20352 → 32640 | true | 0 | 3 |
| 3 | 256 / 256 | 49024 → 53888 | true | 0 | 3 |

Positions use the nested pre-request and post-switch transport snapshots; the JSON's top-level `position_before` is an additional immediate post-setting checkpoint, also checked to be nondecreasing. The zeroes are engine `xrun_count` deltas: the null backend separately emitted pacing-resynchronization events under background QoS. These runs do not establish glitch-free wall-clock pacing.

Launch: `floatctl launch --project P --no-audio --http-port 0`. Playback: `transport_control '{"action":{"action":"play"}}'`. Each change uses `set_app_settings` with the complete settings object and `apply_audio=true`, followed by state/metrics readback and `floatctl --project P capture OUT.wav --seconds 0.3`. Evidence, captures, ownership records and full metrics are in `artifacts/bufaccept/final-native-{one,three}/`; `final-headless/receipts.json` binds the final run to the built production source and executable SHA-256 values. The reusable local harness is `artifacts/bufaccept/headless.py`. Discovery tokens are not included in this report or commits.

## Gates

All Cargo, desktop and floatctl execution uses `taskpolicy -b`; Cargo uses Rust 1.97.0 through `$HOME/.cargo/bin`, `CARGO_BUILD_JOBS=3`, this worktree's `target`, explicit same-worktree `FLOAT_PLUGIN_HOST` and `FLOAT_SELF_CLAP_PATH`, and cleared diagnostic Rust flags. Final tests use `RUST_TEST_THREADS=1` and a short `/tmp/fbac` symlink to the designated scratch directory. Exact argv, effective environment, source hashes, immediate exits and logs are retained in `artifacts/bufaccept/{base-replay,final-focused,gates}/receipts.json`.

| Command (after `taskpolicy -b`) | Exit |
| --- | --- |
| `cargo test -p float-engine --test buffer_size_transport` | 0 |
| `cargo test -p float-plugin-sandbox --lib worker_ -- --nocapture` | 0 |
| `cargo test -p float-plugin-sandbox --test sandbox note_off_published_while_the_child_is_behind_still_releases_the_voice -- --exact --nocapture` | 0 |
| `cargo test -p float-plugin-sandbox --no-fail-fast` | 101 |
| `cargo test -p float-engine --no-fail-fast` | 0 |
| `cargo test -p float-desktop --no-fail-fast` | 101 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 |
| `cargo fmt --all -- --check` | 0 |
| `cargo +nightly-2026-06-11 miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 0 |
| `cargo test -p float-plugin-sandbox --lib control_broker_timeout_tests::missing_echo_times_out_with_live_child_and_cleans_up -- --exact --nocapture` | 0 |
| `cargo test -p float-plugin-sandbox --test mac_appkit_lifecycle -- --nocapture` | 101 |
| `cargo test -p float-desktop --test recording_injection recorded_audio_split_and_recording_undo_redo -- --exact --nocapture` | 101 |

The aggregate gates are **not all green**. The final sandbox run passes the changed input-order/note-off coverage but fails the unchanged broker elapsed-time bound and `appkit_finishes_once_only_when_editor_is_presented`. The broker focused rerun passes. The AppKit focused rerun still fails its visible-editor timer; both default/immediate native probes also fail when compiled directly from byte-identical `d56a1b30` fixture and editor sources (`base-appkit/`, compile exit 0, each probe exit 1). No unrelated AppKit change is included.

Desktop fails only `recorded_audio_split_and_recording_undo_redo`: its unchanged 300 ms recording then split at sample 2400 returns `SplitOutOfBounds`; the focused rerun reproduces it. This fixture does not request a buffer-size change, and its test/source was not modified. No claim of a successful desktop aggregate or baseline desktop rerun is made. The initially observed sandbox note-off recovery-count failure was corrected to match ordered delivery, not classified as a pre-existing failure. `supplemental/` and `timing/` retain all focused outcomes; no failed log was overwritten.

Source-only review found no remaining blockers after tightening same-worktree helper identity; the subsequent note-off assertion update also passed its bounded source review (`review-followup.md`, `review-midi.md`). These reviews are not substitutes for the execution outcomes above.

## Limits

These are debug/null-backend correctness observations under background QoS, not callback-performance or hardware-device measurements. FIFO draining intentionally preserves queued DSP work instead of skipping it; sustained overload can still exceed the ring or bounded admission budget, and actual lost-input/malformed receipts remain inadmissible. Hardware reopening, simultaneous sample-rate changes, third-party vendor plug-ins and other platforms retain their separate qualification lanes.
