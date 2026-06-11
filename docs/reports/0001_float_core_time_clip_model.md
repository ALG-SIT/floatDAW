# Float Core Time / Clip Model Implementation Report

- Date: 2026-06-11
- Scope: Phase 0 workspace skeleton and `float-core` pure model logic
- Design sources:
  - `docs/float_daw_architecture_v3.md` §14
  - `docs/float_daw_architecture_v3_1_addendum.md` A.2-A.3
  - `docs/float_daw_v3_2_pre_implementation_fixes.md` §1
  - `docs/float_daw_v3_3_final_patch.md` §1-§3

## Implemented Structure

```text
Cargo.toml
rustfmt.toml
clippy.toml
.github/workflows/ci.yml
crates/
  float-core/
    src/lib.rs
    src/time.rs
    src/clip.rs
    tests/time_clip_properties.rs
  float-engine/   # placeholder lib
  float-plugin/   # placeholder lib
  float-dsp/      # placeholder lib
  float-media/    # placeholder lib
  float-persist/  # placeholder lib
  float-tools/    # placeholder lib
  float-ffi/      # placeholder lib
docs/
  adr/0000-template.md
  reports/0001_float_core_time_clip_model.md
```

The workspace forbids unsafe code, enables workspace Clippy lints, and has a minimal
GitHub Actions job for format checking, Clippy, and workspace tests.

## Public API

### `float_core::time`

- Constants: `TICKS_PER_QUARTER`
- Integer domains: `BeatTick`, `SampleTime`
- Tempo model: `TempoCurve`, `TempoSegment`, `TempoMap`
- Validation: `TimeModelError`
- Canonical conversion:
  - `TempoMap::beat_to_sample`
  - `TempoMap::sample_to_beat`
- Integer editing:
  - `BeatTick::checked_add`
  - `SampleTime::checked_add`

`BeatTick` and `SampleTime` have private inner values. Their constructors and serde
deserializers reject negative values. Tempo segments persist `start_sample`; conversion
rounding is performed relative to the selected segment anchor with `f64::round`
(round-half-away-from-zero).

### `float_core::clip`

- IDs and scalar values: `ClipId`, `MediaId`, `Db`
- Placement: `TimeBase`, `ClipPlacement`
- Timeline duration: `ClipExtent`, `DurationValue`
- Content: `ClipContent`, `AudioClipContent`, `MidiClipContent`, `Note`
- Fades and stretch: `ClipFades`, `Fade`, `FadeCurve`, `StretchMode`
- Aggregate: `Clip`
- Timebase conversion:
  - `set_clip_timebase`
  - `SetClipTimebaseDiff`
- Validation: `ClipModelError`

`ClipPlacement` is an internally tagged serde enum (`type = musical|absolute`), so an
anchor/timebase mismatch cannot be represented and no separate timebase field is saved.
Audio source positions and lengths are always samples and remain independent from
timeline placement and extent.

## Test Results

Final result:

```text
float-core unit tests:        4 passed, 0 failed
float-core integration tests: 11 passed, 0 failed
workspace total:              15 passed, 0 failed
doc tests:                     0 passed, 0 failed
```

The integration suite contains 8 property tests configured for 256 cases each:
2,048 generated property cases per complete run. It covers:

1. Arbitrary absolute sample placement for audio clips.
2. Absolute placement stability across tempo changes.
3. Musical start movement with unchanged sample extent/content.
4. Zero accumulated error after 1,000 forward and 1,000 reverse sample nudges.
5. Exact Musical to Absolute conversion.
6. Exact Absolute to Musical quantization residual reporting.
7. Full Clip serde roundtrip across placement, extent, fades, and content variants.
8. Rejection of negative `BeatTick` and `SampleTime`.

Unit tests additionally cover positive half-boundary rounding in both conversion
directions, segment-boundary anchoring, enum-tag serialization, non-zero quantization
residuals, and source/timeline duration independence.

## Design Interpretations / ADR Candidates

1. **Tempo-map origin and continuity validation**
   `TempoMap::new` requires the first segment to start at beat 0/sample 0 and requires
   every later `start_sample` to equal the preceding segment's rounded conversion at its
   `start_beat`. The design explicitly requires first beat 0 and persisted sample anchors,
   but does not state constructor validation rules. This prevents gaps and ambiguous
   mappings and should be confirmed in an ADR.

2. **Quantization residual sign**
   `quantize_error_samples` is defined as
   `old_absolute_sample - new_musical_resolved_sample`. Therefore
   `original = quantized + error`. The final patch requires an exact signed error but does
   not define its sign convention.

3. **ID representation**
   `ClipId` and `MediaId` are UUID newtypes serialized as UUID strings. Their concrete
   representation is not fixed by the cited Clip specification.

4. **MIDI note and fade curve minimum vocabulary**
   `Note` uses `start`, `len`, `key`, and `velocity`; `FadeCurve` currently provides
   `Linear` and `EqualPower`. The final patch names these types but does not define their
   fields/variants.

5. **Extreme conversion overflow**
   Canonical conversion follows Rust's saturating float-to-integer cast and uses
   saturating anchor addition at the `i64` limit. Normal project ranges are unaffected,
   but the design does not define maximum timeline bounds or overflow behavior. A future
   ADR should choose explicit project limits or fallible conversion APIs.

No audio I/O, UI, persistence I/O, MCP, threading, clock access, or unsafe code was added.

## Unresolved / Handoff

- Decide the ADR candidates above before persistence schemas become stable.
- `TempoCurve` supports only `Constant`, as required through Phase 2.
- `float-persist` should enable exact floating-point JSON roundtrip behavior (or choose a
  different stable format) when implementing project save/load. The property suite uses
  serde_json's `float_roundtrip` feature.
- Decide whether invalid direct construction of public sample-duration enum variants
  should remain validation-based or be replaced by another non-negative duration newtype.
- Add schema versioning and migration tests when `float-persist` begins.

## Commands Executed

```text
rustc --version
  rustc 1.90.0 (1159e78c4 2025-09-14)

cargo --version
  cargo 1.90.0 (840b83a10 2025-07-30)

cargo fmt --all
  completed successfully

cargo fmt --all -- --check
  initial check reported formatting differences
  final check completed successfully with no differences

cargo clippy --workspace --all-targets -- -D warnings
  completed successfully; 0 warnings

cargo test --workspace
  initial development run: 14 passed, 1 failed
  failure: serde_json default float parsing changed the least-significant bit of a Db value
  resolution: enabled serde_json's float_roundtrip feature for the roundtrip test suite

cargo test --workspace --locked
  final run completed successfully; 15 passed, 0 failed
  property tests: 8 properties x 256 cases = 2,048 cases

cargo clippy --workspace --all-targets --locked -- -D warnings
  final run completed successfully; 0 warnings

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  completed successfully; public documentation generated with 0 warnings
```
