# Status: Complete

Task 0032 Phase 4 MIDI + Piano Roll is implemented without committing.

## Acceptance Matrix

| # | Condition | Result | Evidence |
|---|---|---|---|
| 1 | MIDI clip/note model roundtrip | PASS | `midi_clip_roundtrips_through_json`; existing persist `save_load_roundtrip_preserves_complete_project` passed in workspace test |
| 2 | MIDI edit CommandBus 5-stage/undo/schema/injection boundary | PASS | `midi_note_commands_commit_diff_and_undo_through_command_bus`; `schema_v4_capabilities_publish_embedding_analysis`; `phase4_midi_commands_are_published` |
| 3 | Note event RT path allocation-gated | PASS | `midi_note_synth_callback_path_is_allocation_free`, allocation violations 0 |
| 4 | Built-in synth determinism | PASS | `midi_builtin_synth_is_bit_exact` |
| 5 | Piano roll UI command editing | PASS | `piano roll command helpers` in `apps/desktop/src/App.test.tsx`; UI adds/displays/selects/moves/resizes/deletes/velocity-edits MIDI notes via Batch commands |
| 6 | Build/test/clippy/fmt | PASS | `cargo test --workspace --all-targets`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo fmt --all -- --check`; `npm test -- --run`; `npx tsc -b`; `npm run build` |
| 7 | plugin/semantic/ml unchanged | PASS | `git diff --name-only` only shows `float-core`, `float-engine`, `float-tools` schema/tests, `apps/desktop`, and this report |

## Added / Changed Files

- `crates/float-core/src/command.rs`: implemented Phase 4 MIDI note commands: add, delete, move, resize, velocity. Commands are available, safe, diffable, undoable through existing snapshots, and published in schema.
- `crates/float-core/tests/command_bus_properties.rs`: MIDI command/undo/injection-boundary and MIDI clip JSON roundtrip tests.
- `crates/float-engine/src/event.rs`: added allocation-free `RtEvent::NoteOn` / `NoteOff` block event payloads.
- `crates/float-engine/src/graph.rs`: compiles MIDI clip notes to sample ranges and renders a deterministic minimal sine synth.
- `crates/float-engine/tests/playback_phase0.rs`: MIDI RT allocation gate and deterministic synth tests.
- `crates/float-tools/src/schema.rs`: `COMMAND_SCHEMA_VERSION` bumped to 4.
- `crates/float-tools/tests/tool_api.rs`: Phase 4 MIDI command schema availability tests.
- `apps/desktop/src/*`: MIDI clip typing, piano roll UI, MIDI track/clip creation, command helper tests, and audio content serde shape fixes.
- `docs/reports/0032_phase4_midi_pianoroll.md`: this report.

## RT Invariants

MIDI notes are converted during graph compilation into `CompiledMidiNote` values with absolute sample start/end. The RT callback only scans preallocated vectors and computes deterministic samples; it does not allocate, lock, or perform I/O. The new note RT event variants are plain copyable payloads; queue overflow does not use the SetParam coalescing mailbox for note events because coalescing note-on/off would break ordering semantics.

## Command Isomorphism

MIDI edits are normal `Command` variants and pass through the same validate, dry-run, diff, permission, commit/propose pipeline as UI and AI edits. The injection-boundary test uses an AI actor and an instruction-like MIDI track name; Core treats names as data and policy remains based on command kind plus structured diff.

## Known Limits

- The built-in MIDI instrument is intentionally minimal: deterministic sine synthesis, no envelopes beyond short attack/release, no instrument selection, no sustain/pitch bend.
- Piano roll editing is command-driven with buttons/slider rather than drag gestures. It displays notes and supports add, move, resize, velocity, and delete through the shared Batch API.
- Core `Project` itself is not directly serde-serialized in `float-core`; project.json roundtrip remains owned by `float-persist`. The workspace persistence roundtrip passed.

## Handoff

Future work should add richer note identity if multi-select editing needs duplicate note disambiguation beyond exact note values, add drag interactions to the piano roll, and route MIDI note events into hosted instruments once plugin MIDI input is in scope.
