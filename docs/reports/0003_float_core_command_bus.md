# Float Core CommandBus / Project / History Implementation Report

- Date: 2026-06-11
- Scope: Float DAW Phase 0 pure project state, transactional CommandBus, policy, history, undo/redo
- Design sources:
  - `docs/float_daw_architecture_v3.md` §0, §3, §4, §11
  - `docs/float_daw_architecture_v2.md` §3.2
  - `docs/float_daw_v3_3_final_patch.md` §1-§3

## ADR 0001 / 0002 Confirmation

Both prerequisite ADRs already existed before this task:

| ADR | Result |
|---|---|
| `docs/adr/0001-tempo-map-continuity-validation.md` | Existing, status Accepted |
| `docs/adr/0002-quantize-error-sample-sign.md` | Existing, status Accepted |

No replacement or duplicate ADR was created.

## Module Structure

```text
crates/float-core/src/
  lib.rs
  time.rs             # existing canonical time model
  clip.rs             # existing v3.3 clip model
  project.rs          # Project/Track/Mixer/Media state
  command.rs          # Command vocabulary/capability/diff/apply logic
  command_bus.rs      # transactional pipeline/policy/revision/drafts
  history.rs          # actor/history/snapshot undo records

crates/float-core/tests/
  time_clip_properties.rs
  command_bus_properties.rs
```

`lib.rs` re-exports all five model modules. `#![forbid(unsafe_code)]` and
`#![deny(missing_docs)]` remain active.

## Public API Summary

### `project`

- IDs: `ProjectId`, `TrackId`, `InstanceId`, `AutomationLaneId`
- Metadata: `ProjectMeta`, `TimeSignature`
- Track state: `Track`, `TrackKind`, `TrackMixState`, `Pan`
- Placeholders: `EffectInstance`, `AutomationLane`
- Mixer/media: `MixerState`, `MediaAsset`, `MediaStorageMode`
- Aggregate: `Project`, `ProjectError`
- Read API: `Project::meta/tracks/mixer/pool/track/clip/validate`

All `Project` and `Track` fields are private. Public APIs return immutable references or
copied scalar values. Mutation helpers are `pub(crate)` and are used only by command
application.

### `command`

- Command metadata: `CommandKind`, `COMMAND_KINDS`, `CommandCapability`,
  `CommandAvailability`, `PermissionClass`, `command_capability`
- Command interface: `CommandImpl::{validate, kind, describe}`
- Transaction unit: `Batch` / `CommandBatch`
- Available command payload types: `AddTrack`, `DeleteTrack`, `SetTrackParam`,
  `AddClip`, `MoveClip`, `SplitClip`, `TrimClip`, `SetFade`, `SetClipGain`,
  `SetClipTimebase`, `DeleteClip`
- Planned payload types: `SetTempo`, `AddNotes`, `InsertEffect`, `SetEffectParam`,
  `SetEffectEnabled`, `LoadPluginPreset`, `ReplacePluginChain`,
  `AddAutomationPoint`, `SetAutomationCurve`, `ClearAutomation`
- Diff: `StructuredDiff`, `DiffChange`, `DiffTarget`, `DiffOperation`, `DiffValue`,
  `DiffImpact`, `ClipState`
- Error: `CommandError`

Every concrete command payload and the aggregate `Command` implement `CommandImpl`.

### `command_bus`

- Revision/policy: `ProjectRevision`, `PermissionLevel`, `CommandPolicy`
- Apply context/results: `ApplyMode`, `ApplyContext`, `ApplyBatchResult`,
  `CommitResult`, `Draft`
- History navigation result: `HistoryMoveResult`
- Bus: `CommandBus::{new, with_revision, apply_batch, commit_draft, undo, redo}`
- Core policy enforcement: `check_permission`

### `history`

- `HistoryEntryId`, `Timestamp`, `Actor`
- `SnapshotRef`, `UndoStrategy`, `HistoryEntry`

`Timestamp` is an externally supplied opaque `i64`; Float Core does not read a clock.

## Project State and Structural Sharing

The implementation uses hierarchical `Arc` copy-on-write:

```text
Project
  Arc<ProjectMeta>
  Arc<Vec<Track>>
    Track
      Arc<Vec<Clip>>
      Arc<Vec<EffectInstance>>
      Arc<Vec<AutomationLane>>
  Arc<MixerState>
  Arc<Vec<MediaAsset>>
```

`Project::clone` is cheap. Commands call `Arc::make_mut` only along the modified path.
Editing one clip clones the track vector shallowly and the selected track's clip vector;
metadata, media pool, mixer, unrelated clip vectors, and history snapshots remain shared.

### ADR Candidate: Arc CoW vs Persistent Collections

Selected: standard-library `Arc` with ordered `Vec` containers.

Reasons:

- no new dependency in the core data model;
- track and clip order are naturally represented by `Vec`;
- Phase 0 projects are small, while snapshots and unchanged subtrees remain shared;
- ownership and mutation boundaries are explicit and easy to audit.

Alternatives:

- `im` persistent vectors/maps: better asymptotic path updates for large projects, but adds
  a dependency and changes ordering/index semantics;
- one `Arc<ProjectData>`: simpler, but the first edit deep-clones all tracks, clips, mixer,
  and pool, reducing useful sharing.

Re-evaluate after real large-project clone/update benchmarks.

## Command Availability

| Command | Availability | Permission | Notes |
|---|---|---|---|
| AddTrack | Available | Safe | caller supplies deterministic `TrackId` |
| DeleteTrack | Available | Destructive | removes contained clips |
| SetTrackParam | Available | Safe | typed volume/pan/mute/solo |
| AddClip | Available | Safe | explicit placement/extent/content |
| MoveClip | Available | Safe | placement plus optional destination track |
| SplitClip | Available | Safe | relative typed offset plus caller-supplied right ID |
| TrimClip | Available | Safe | result may be classified destructive by diff |
| SetFade | Available | Safe | optional typed `Fade` |
| SetClipGain | Available | Safe | finite `Db` |
| SetClipTimebase | Available | Safe | diff always carries quantization residual |
| DeleteClip | Available | Destructive | exact snapshot undo |
| SetTempo | Planned phase 1 | Safe | see decision below |
| AddNotes | Planned phase 4 | Safe | MIDI/piano-roll phase |
| InsertEffect | Planned phase 3 | Safe | type only |
| SetEffectParam | Planned phase 3 | Safe | type only |
| SetEffectEnabled | Planned phase 3 | Safe | type only |
| LoadPluginPreset | Planned phase 3 | Safe | type only |
| ReplacePluginChain | Planned phase 3 | Destructive | type only |
| AddAutomationPoint | Planned phase 3 | Safe | type only |
| SetAutomationCurve | Planned phase 3 | Safe | type only |
| ClearAutomation | Planned phase 3 | Destructive | type only |

No current command is `ProposeOnly` or `Disabled`; both states are represented and
queryable for later capability changes.

### SetTempo Decision

`SetTempo` remains `Planned { phase: 1 }`.

The existing time/clip property suite already verifies Musical and Absolute behavior
against different `TempoMap` values. Making tempo mutation Available now would require
defining segment insertion, downstream persisted sample-anchor recomputation, and
multi-segment edit semantics, none of which are fixed by this task. A partial constant-BPM
implementation would create a misleading public contract.

## v2 §3.2 Differences

| v2 command/signature | Phase 0 implementation | Difference/reason |
|---|---|---|
| Play / Stop / Seek | not defined | transport/runtime operation, outside pure project editing scope |
| SetTempo `{ bpm, at: Option<BeatTime> }` | typed, Planned phase 1; `at: Option<BeatTick>` | canonical v3 time type; mutation semantics deferred |
| AddTrack `{ kind, name }` | adds caller-supplied `id` | deterministic pure core; no random ID allocation |
| DeleteTrack `{ track }` | same target | destructive policy class added |
| SetTrackParam `{ param, value: f64 }` | `TrackParam::{Volume(Db), Pan(Pan), Mute(bool), Solo(bool)}` | prevents bool/f64 and parameter/value mismatches |
| no AddClip variant | `AddClip { track, clip, placement, extent, content }` | required for import-result placement |
| MoveClip `{ to: BeatTime }` | `to: ClipPlacement` | supports Musical and Absolute without a Beat-only API |
| SplitClip `{ at: BeatTime }` | `at: DurationValue`, plus `right_clip` | relative typed split and deterministic new ID |
| TrimClip `{ edge, to: BeatTime }` | `new_length: DurationValue` | explicit resulting extent; no Beat-only API |
| SetFade `{ length: BeatDuration, curve }` | `fade: Option<Fade>` | typed domain and clear operation in one command |
| no SetClipGain variant | `SetClipGain { clip, gain: Db }` | required Phase 0 subset |
| no SetClipTimebase variant in v2 | `SetClipTimebase { clip, timebase }` | v3.3 requirement |
| DeleteClip `{ clip }` | same target | destructive policy class added |
| AddNotes | typed, Planned phase 4 | MIDI implementation deferred |
| effect commands | typed, Planned phase 3 | placeholder identifiers/strings only |
| automation commands | typed, Planned phase 3 | time uses `ClipPlacement`/`DurationValue`; curve body remains placeholder |
| `Command::Batch` enum variant | standalone `Batch` / `CommandBatch` | avoids recursive command nesting; one explicit transaction boundary |

`AddClip` defaults fades to none and gain to unity. Subsequent `SetFade` and
`SetClipGain` commands remain independently explainable and undoable.

## Transactional Pipeline

`CommandBus::apply_batch` has the five v3 §4 stages as separate internal operations:

1. `validate_all`: availability and command validation against the same base snapshot;
2. `dry_run_apply`: sequentially re-validates and applies each command to a cloned draft;
3. `build_structured_diff`: replays command descriptions and verifies the replayed draft
   equals the dry-run draft;
4. `check_permission`: checks command classes, confirmation kinds, command count, diff
   impact, and result-level destructive effects;
5. `commit_atomically`: replaces project/revision and appends one history entry, or returns
   a non-committed `Draft`.

The second validation in dry-run is intentional: it catches interactions created by prior
commands while preserving the design's stage-one base-snapshot validation rule.

Proposal results contain `base_revision`, the original `Batch` (label and commands),
`StructuredDiff`, and the immutable draft project. `commit_draft` rejects stale revisions
and re-runs the complete pipeline.

### Diff-Based Permission

`check_permission` independently checks:

- command kind (`DeleteTrack`, `DeleteClip`, and planned destructive kinds);
- resulting diff (`destructive_effects`, including trimming a clip to zero);
- command count;
- affected entity count.

Deleting one track containing three clips has command count 1 and diff impact 4. It can
therefore pass the batch-count limit and fail the result-impact limit.

### ADR Candidate: Diff Budget

The specified `CommandPolicy` has no separate `max_diff_impact` field. Phase 0 uses
`max_batch_size` as both:

- maximum submitted command count;
- maximum resulting affected-entity count.

This provides the required independent diff gate without silently extending persisted
policy schema. A later ADR should decide whether to add a separately configurable
`max_diff_impact`.

## History / Undo

Each direct commit appends:

```text
HistoryEntry {
  id,
  actor: User | AI { session_id },
  label,
  forward_commands,
  structured_diff,
  undo_strategy,
  timestamp,
}
```

All Phase 0 commits select:

```text
UndoStrategy::Snapshot { before, after }
```

`undo` and `redo` are methods on `CommandBus`, enforce execute permission, switch exact
shared snapshots, move the history cursor, and increment `ProjectRevision`. A new commit
after undo truncates the redo tail.

`InverseCommands` is defined for the v3 hybrid model but is not selected yet. Snapshot-only
behavior is simpler and exact for deletes, split/trim source-range changes, and batches.
Inverse selection can be added after command normalization and merge behavior are stable.

## Tests

Final `float-core` result:

| Suite | Passed | Failed |
|---|---:|---:|
| unit tests (`time`) | 4 | 0 |
| CommandBus integration | 11 | 0 |
| existing time/clip integration | 11 | 0 |
| total | 26 | 0 |

Property tests:

- existing time/clip: 8 properties × 256 cases = 2,048 cases;
- transactional partial-apply: 1 property × 256 cases = 256 cases;
- total: 9 properties, 2,304 generated cases.

The partial-apply property submits two `AddTrack` commands with the same new `TrackId`.
Both pass stage-one validation against the base snapshot; the second fails during
sequential dry-run. The assertion compares the entire `CommandBus`, covering project,
revision, history, history cursor, and next history ID.

Required acceptance coverage:

1. no partial apply: property test, complete bus equality;
2. snapshot undo/redo roundtrip: project equality and revision increments;
3. destructive rejection/confirmation: `DeleteTrack`;
4. planned command error: `SetTempo`, including `planned_phase = Some(1)`;
5. command-count and diff-impact limits: independently tested;
6. timebase diff residual: exact `quantize_error_samples = -1` case;
7. User and AI actors: one chronological shared history;
8. previous time/clip tests: all 11 tests pass.

Additional coverage includes proposal non-mutation, explicit AddClip domains, all
Available clip edits, all track parameter variants, source-range updates, cross-track
movement, and `DeleteClip`.

Workspace result:

- 28 passed, 0 failed, 1 ignored in the normal workspace run;
- the ignored full 10,000-swap basedrop gate was run separately and passed;
- Clippy: 0 warnings with `-D warnings`;
- rustdoc: 0 warnings with `RUSTDOCFLAGS=-D warnings`;
- formatting check: passed.

## Design Interpretations / ADR Candidates

1. **Hierarchical Arc CoW**: selected as described above; benchmark against `im` later.
2. **Caller-supplied IDs**: commands that create entities carry IDs. This keeps Float Core
   deterministic and avoids randomness/I/O hidden inside command application.
3. **Base validation plus draft re-validation**: stage one follows v3 literally; stage two
   catches inter-command conflicts. A batch cannot reference an entity created earlier in
   the same batch because stage one validates all commands against the base snapshot.
   Supporting such dependencies would require a design change to staged validation.
4. **Diff budget**: `max_batch_size` also bounds affected entities until policy schema gains
   a separate field.
5. **Snapshot-only selection**: `InverseCommands` is typed but not selected in Phase 0.
6. **Split/trim semantics**: split points are relative `DurationValue`; trim specifies the
   resulting length. Audio source ranges are partitioned proportionally to timeline extent.
   More detailed stretch-mode edit semantics should be fixed before persistence schema
   stability.
7. **Opaque timestamp**: Float Core stores caller-provided `i64` and does not prescribe an
   epoch/unit yet.
8. **Project/Command serde deferred**: existing leaf time/clip/media values are serializable,
   but Arc-backed aggregate state and command/history envelopes intentionally await the Save
   Transaction schema task.

No audio, UI, MCP, file I/O, thread creation, clock access, or unsafe code was added.

## Unresolved / Next Task Handoff

For Save Transaction Phase 0 minimum:

- define stable serde envelopes for `Project`, `Command`, `StructuredDiff`,
  `ProjectRevision`, and current-state persistence;
- serialize Arc-backed state by value without exposing mutable fields;
- persist `schema_version` and validate/migrate on load;
- include `project_revision` in the manifest/current-state relationship;
- keep history as audit/undo support, not the sole recovery source;
- define timestamp unit and ID allocation responsibility at the application boundary;
- add project save/load roundtrip tests for tracks, mixer, media storage mode, clips, and
  tempo map;
- decide whether history snapshots are memory-only or receive persisted snapshot refs;
- decide the separate diff-impact policy field before policy persistence freezes;
- define dependent-command batch semantics before Tool API clients rely on
  AddTrack-then-AddClip in one batch.

## Commands Executed

```text
cargo check -p float-core
  passed

cargo test -p float-core --test command_bus_properties
  11 passed, 0 failed

cargo fmt --all -- --check
  passed

cargo test --workspace --locked
  28 passed, 0 failed, 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed, 0 warnings

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed, documentation generated with 0 warnings

cargo test -p float-engine --test basedrop_adoption_gate --locked -- --ignored
  full 10,000-swap gate: 1 passed, 0 failed
```

The workspace directory did not contain `.git`; Git status/diff metadata was therefore
not available during this task.
