# Save Transaction Phase 0 and Intra-Batch Dependency Report

- Date: 2026-06-11
- Scope: ADR-0003, `float-core` dependent batches, `float-persist` Phase 0 save/load

## Git Initialization

The workspace had no `.git` directory. It was initialized on branch `main`.

`.gitignore` now excludes:

- `/target/`
- `node_modules/`
- `.DS_Store`
- `.idea/`
- `.vscode/`
- swap files

The initial root commit is:

```text
3385119c330598b0dcd5011d3c91e2f620ee5e26
feat: implement phase 0 project persistence
```

The report is committed separately because a commit cannot contain its own final hash.

## ADR-0003 and Dependent Batches

[`ADR-0003`](../adr/0003-intra-batch-dependency-validation.md) was accepted.

The transactional stages now have these responsibilities:

1. `validate_all`: non-empty labels, command-local structural validity, and command
   availability.
2. `dry_run_apply`: for each command, validate references and state-dependent constraints
   against the draft produced by all preceding commands, then apply it.
3. Diff replay, permission checks, and atomic commit remain unchanged.

`CommandImpl::validate` still performs complete validation against a supplied `Project`.
Only CommandBus stage 1 uses the narrower structural validator.

Acceptance tests:

| Case | Result |
|---|---|
| `AddTrack` then `AddClip` targeting the new track | committed as one batch |
| undo after the dependent batch | track and clip both removed in one undo |
| `AddTrack` then `AddClip` targeting another missing track | `TrackNotFound` |
| failed dependent batch | complete `CommandBus` equality before/after |
| duplicate ID failure during sequential apply | complete `CommandBus` equality before/after |

`float-core` result: 28 passed, 0 failed.

## Project JSON Schema

`float-persist::ProjectEnvelope` owns the stable schema. `Project` and its Arc-backed
aggregates are copied into value vectors. Loading reconstructs new Arc ownership through
validated core constructors.

Root fields:

| Field | Meaning |
|---|---|
| `schema_version` | fixed at `1` |
| `app_version` | writer application version |
| `project_id` | stable UUID |
| `sample_rate` | project sample rate |
| `tempo_map` | anchored tempo segments |
| `time_signature` | numerator and denominator |
| `tracks` | tracks, clips, mix state, effect/automation placeholders |
| `mixer` | master-track routing |
| `pool` | media records including `storage_mode` |
| `project_revision` | committed CommandBus revision |

History and Commands are not serialized. `history.jsonl` remains Phase 1.

Example:

```json
{
  "schema_version": 1,
  "app_version": "0.1.0",
  "project_id": "00000000-0000-0000-0000-000000000007",
  "sample_rate": 48000,
  "tempo_map": {
    "sample_rate": 48000,
    "segments": [
      {
        "start_beat": 0,
        "start_sample": 0,
        "bpm": 120.0,
        "curve": "constant"
      }
    ]
  },
  "time_signature": {
    "numerator": 4,
    "denominator": 4
  },
  "tracks": [
    {
      "id": "00000000-0000-0000-0000-000000000007",
      "kind": "audio",
      "name": "Voice",
      "clips": [],
      "chain": [],
      "automation": [],
      "volume": 0.0,
      "pan": 0.0,
      "mute": false,
      "solo": false
    }
  ],
  "mixer": {
    "master_track": null
  },
  "pool": [],
  "project_revision": 1
}
```

The production `serde_json` dependency enables `float_roundtrip`. This is documented in
`schema.rs`; BPM, gain, pan, and stretch-rate f64 values roundtrip without least-significant
bit changes. The persistence test generates these values rather than limiting them to
human-friendly decimals.

## Save Transaction

Public entry point:

```text
save_project(project_dir, project, revision, app_version)
```

Implemented sequence:

1. encode `project.json` and calculate its exact-byte BLAKE3 hash;
2. write and fsync `project.json.tmp`;
3. if current exists, copy and fsync it as a temporary backup and atomically publish
   `project.json.bak`;
4. atomically replace `project.json` and fsync its parent directory on POSIX;
5. write and fsync `manifests/current.json.tmp`;
6. atomically replace `manifests/current.json` and fsync its parent on POSIX.

The backup is published before current replacement on POSIX because the old inode is no
longer addressable by name after replacement. This ordering preserves the required
previous generation at every crash point; the current manifest still selects the old
current until the new current and manifest are complete.

The manifest contains:

```json
{
  "project_json_hash": "<64 lowercase BLAKE3 hex characters>",
  "project_revision": 1,
  "schema_version": 1
}
```

No `staging/`, autosave, recovery storage, GC, clean-shutdown marker, or directory
reservation was added.

## Load Rule

Public entry point:

```text
load_project(project_dir) -> LoadOutcome
```

`LoadOutcome` always exposes `LoadDecision`:

- `UseCurrent`
- `UseProjectBak { reason }`
- `EnterRecovery { reason }`

Current is selected only when manifest parsing succeeds, schema is supported, the exact
project hash matches, project JSON parses and passes core validation, and revision/schema
metadata agree.

Backup selection does not require equality with the current manifest. Phase 0 has no
trusted separate backup manifest; backup integrity therefore means successful JSON parse
and complete core validation. If both candidates fail, no project is returned.

Schema version mismatch returns `EnterRecovery::SchemaMismatch`; there is no migration
chain in Phase 0.

## Crash Simulation

All cases use temporary directories and explicit file-state manipulation.

| Simulated state | Expected decision | Result |
|---|---|---|
| complete project + matching manifest | `UseCurrent` | passed |
| only `project.json.tmp`, no current/manifest/bak | `EnterRecovery(ManifestMissing, BackupMissing)` | passed |
| corrupted `project.json`, valid previous backup | `UseProjectBak(ProjectHashMismatch)` | passed |
| new current with old manifest | `UseProjectBak(ProjectHashMismatch)` | passed |
| corrupt manifest with valid previous backup | `UseProjectBak(ManifestInvalid)` | passed |
| hash mismatch with no backup | `EnterRecovery(NoValidProject)` | passed |
| unsupported manifest schema | `EnterRecovery(SchemaMismatch)` | passed |

The backup-generation test saves generation 1 and generation 2, corrupts current, and
confirms that the selected backup equals generation 1 including its revision.

## OS Boundary

All OS-specific replacement behavior is isolated in:

```text
crates/float-persist/src/platform.rs
```

| Platform | Implementation |
|---|---|
| macOS/POSIX | same-volume `std::fs::rename`, then parent-directory `fsync` |
| Windows, destination exists | `ReplaceFileW` first |
| Windows, destination absent | `MoveFileExW(MOVEFILE_REPLACE_EXISTING \| MOVEFILE_WRITE_THROUGH)` |
| other targets | rename without parent-directory fsync |

Unsafe code is limited to two Windows-only FFI call sites, one each for `ReplaceFileW`
and `MoveFileExW`. The source/destination UTF-16 buffers are immutable, NUL-terminated,
and live for each call. No unsafe code is compiled on the tested macOS path.

The Windows function signatures were checked against `windows-sys 0.61.2`. A
`#[cfg(windows)]` unit test verifies the MoveFileEx fallback flags. This machine only has
the macOS Rust target installed, so Windows compilation and runtime behavior were not
executed. Sharing violations and filesystem-specific replacement guarantees therefore
remain Windows CI work.

## Test Results

Persistence coverage:

- one proptest, 64 generated projects;
- every generated project contains multiple tracks, both placement variants, both extent
  variants, no fade plus Linear and EqualPower fades, all three media storage modes, all
  three stretch modes, MIDI, mixer master routing, and effect/automation placeholders;
- save/load compares complete `Project`, `ProjectRevision`, and `app_version`;
- exact manifest BLAKE3 is compared against the stored bytes.

Final results:

| Suite | Passed | Failed | Ignored |
|---|---:|---:|---:|
| `float-core` | 28 | 0 | 0 |
| `float-engine` normal gate | 2 | 0 | 1 |
| `float-persist` | 6 | 0 | 0 |
| workspace total | 36 | 0 | 1 |
| basedrop full 10,000-swap gate, separate run | 1 | 0 | 0 |

Property total: 2,368 generated cases (2,304 existing/core plus 64 persistence).

Clippy, rustdoc with warnings denied, and rustfmt check all passed with zero warnings or
format differences.

## ADR Candidates and Unresolved Work

1. **Stable JSON float policy**: freeze `serde_json + float_roundtrip` as a compatibility
   requirement or define canonical numeric encoding before third-party project writers.
2. **Backup integrity metadata**: Phase 1 should decide whether each saved generation gets
   its own manifest/hash instead of relying on parse plus model validation for `.bak`.
3. **Save concurrency**: Phase 0 has no inter-process lock. Concurrent writers can race on
   fixed `.tmp` paths and require an ownership/locking ADR before UI and autosave can save
   simultaneously.
4. **POSIX backup ordering**: document the pre-replace backup publication as the normative
   durability sequence, including behavior on network and non-local filesystems.
5. **Windows replacement guarantees**: add Windows CI/runtime crash tests for sharing
   violations, antivirus/file-indexer interference, ReplaceFile fallback classification,
   and filesystem behavior.
6. **Migration chain**: schema mismatch deliberately stops at recovery. Migration and
   version negotiation remain Phase 1 or later.
7. **Phase 1 persistence**: staging, autosave generations, recovery UI candidates,
   history.jsonl CRC, referenced-asset validation, and delayed GC are not implemented.

## Next Task Handoff: AudioBackendAdapter and WAV Playback

- Construct runtime state with `CommandBus::with_revision(loaded.project, loaded.revision)`.
- Treat `ProjectMeta.sample_rate` as the project timeline rate; backend device negotiation
  belongs behind `AudioBackendAdapter`.
- Resolve `MediaAsset.proxy_ref` in `float-media`/application service code. Do not add file
  I/O to `float-core`.
- WAV import/playback should preserve the project-owned proxy boundary and update project
  state through Commands/CommandBus.
- Call `save_project` with the current CommandBus project and revision after committed
  edits. History is memory-only for this Phase 0 persistence path.
- Backend/device state is runtime state and must not be added to `project.json`.

## Commands Executed

```text
git init -b main
  initialized empty repository on main

cargo test --workspace --locked
  baseline: 28 passed, 0 failed, 1 ignored
  final: 36 passed, 0 failed, 1 ignored

cargo test -p float-core --locked
  28 passed, 0 failed

cargo test -p float-persist --locked
  6 passed, 0 failed
  persistence property: 64 generated cases

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed, 0 warnings

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed, 0 warnings

cargo fmt --all -- --check
  passed

cargo test -p float-engine --test basedrop_adoption_gate --locked -- --ignored
  full 10,000-swap gate: 1 passed, 0 failed

cargo fetch --locked --target x86_64-pc-windows-msvc
  fetched windows-sys 0.61.2 for source/signature verification

git commit -m "feat: implement phase 0 project persistence"
  root commit 3385119c330598b0dcd5011d3c91e2f620ee5e26
```
