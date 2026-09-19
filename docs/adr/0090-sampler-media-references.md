# ADR-0090: Sample-playing instruments reference media through the project model, not their state blob

- Status: Accepted
- Date: 2026-09-19
- Implemented: 2026-09-19 (phase 0090)
- Owners: Float DAW maintainers

## Context

Phase 0090 adds `float.drums`, a fully synthetic drum kit whose whole state is
scalar parameters. The next instrument in the backlog — a sample-playing drum
machine, and later a general sampler — is the first built-in that must name
audio the project owns. That raises a question the existing plug-in model has
never had to answer: **where does a plug-in's reference to a media asset live?**

The relevant constraints today:

- `project.json` is the authority for current state (v3 §2). `Project::validate`
  already rejects an audio clip whose `media_id` is absent from the pool
  (`crates/float-core/src/project.rs`), so dangling media references are a
  modelled error, not a runtime surprise.
- A plug-in's persisted state is an opaque blob addressed by a BLAKE3 hash
  (`PluginInstance::state_ref` → `StateBlobRef`). `float-core` never looks
  inside it; `float-persist` only hashes and verifies it.
- Delayed GC (`crates/float-persist/src/gc.rs`) computes liveness from two
  sources: every `MediaAsset::proxy_ref` in the pool, and every plug-in
  `state_ref` hash. **Nothing prunes the pool**, so an asset in the pool is
  never collected — but equally, nothing can see a media id that is hidden
  inside a blob.
- The graph compiler already receives `PlaybackMedia`
  (`HashMap<MediaId, MediaBuffer>`) for audio clip playback, so the buffers a
  sampler needs are already resolved on the non-RT side at compile time.
- UI, AI and MCP may not mutate project state except through a `Command`
  (v3 §4), and a batch is all-or-nothing.

## Decision

A built-in instrument's media references are **typed fields of the project
model**, carried on the plug-in instance, and are assigned by a dedicated
`Command`. The opaque state blob continues to carry only what `float-core` has
no reason to understand — scalar parameters and DSP state.

Concretely, for the sampling instruments:

1. `PluginInstance` gains an ordered, validated list of media references
   (one entry per pad or zone, each an existing `MediaId`). It is part of the
   serialized project and therefore of `schema_version`.
2. `Project::validate` rejects a plug-in media reference that is not in the
   pool, exactly as it already does for an audio clip.
3. A new command assigns and clears those references. It validates, diffs,
   requires permission and undoes like every other command; nothing writes a
   pad assignment by any other route.
4. `GraphCompiler` resolves each reference against the `PlaybackMedia` it is
   already given and installs the resulting buffers in the compiled processor
   before publication. A reference the map cannot satisfy raises a
   `plugin_media_missing` `GraphCompileWarning` and **leaves that pad on its
   synthetic voice**; it never fails the whole graph.

   Implementation note: this was written as "degrades that pad to silence", and
   the implementation deliberately does better. `float.drums` always has a
   synthetic voice behind every pad, so a project opened without its media still
   plays a kit instead of a gap. Silence remains the right degrade for an
   instrument that has nothing to fall back to.
5. Media buffers reach the RT processor as immutable shared data built on the
   non-RT side. A sampler pad reads a fully resident buffer — streaming proxies,
   which can under-run, are not eligible (`MediaBuffer::is_resident`).
6. A pool asset records the name of the file it was imported from
   (`MediaAsset::display_name`). Both of its stored references are content
   hashes, so without this the only name a slot could show a person is a hash.

## Consequences

Positive:

- Dangling references become a validation error at the same layer that already
  catches them for clips, instead of a silent missing sound at render time.
- Pad assignment is addressable by the AI and the Tool API as a first-class
  command with a schema, rather than as an opaque blob rewrite.
- GC liveness stays correct without teaching `float-persist` to parse instrument
  state: the reference is visible in the project model it already walks.
- The same mechanism serves the later general sampler without a second design.

Negative and follow-up:

- `schema_version` must be bumped, with a migration that reads older projects
  (no references) and a save/load round-trip test, per the repository's schema
  rule.
- `RtPluginProcessor::builtin` cannot construct a sampler: it takes only an id,
  a sample rate and parameters. A separate construction path that also takes
  resolved buffers is required, and the processor pool's adoption check must
  treat a changed media reference as "not the same processor".
- The engine's compiled-graph memory grows with the kit; the plug-in instance
  therefore owns shared buffers rather than copies.
- `MediaAsset` grows a `display_name`, which rides the same schema bump.
  Assets imported before it show a short hash prefix instead.
- Import is not in fact WAV-only: `MediaImportService` decodes WAV, AIFF, FLAC,
  MP3 and the M4A family, so the bundled kit ships as its unmodified CC0 FLAC
  originals. (The earlier claim here was wrong; only the proxy is WAV.)

## Alternatives Considered

**Media ids inside the opaque state blob.** Cheapest to implement — no schema
change, no new command — and rejected because it hides a project-level
reference from the only layer allowed to validate it. Core could not reject a
dangling id, GC could not see the reference, and the AI could only change a pad
by rewriting a blob it is not allowed to author.

**A pad's sample as a file path rather than a pool asset.** Rejected because it
bypasses the media pool's hashing, proxy conversion and relink machinery, and
would make a project non-portable in exactly the way the pool exists to prevent.

**A dedicated "sample pool" separate from the media pool.** Rejected as a second
mechanism for a solved problem: the media pool already models ownership,
hashing, proxies, storage mode and relinking.
