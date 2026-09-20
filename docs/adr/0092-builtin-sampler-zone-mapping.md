# ADR-0092: The built-in sampler maps zones by nearest root, and is silent until one is loaded

- Status: Accepted
- Date: 2026-09-20
- Owners: Float DAW maintainers

## Context

ADR-0090 built the media-reference mechanism for `float.drums` and named "later a
general sampler" as the next user of it. `float.sampler` is that instrument:
eight key zones, each playing one pool asset transposed by how far the played
note sits from the zone's root note, through a shared amplitude envelope and
filter, with sixteen voices.

Two questions had to be answered before writing it, and neither has a single
obvious answer:

1. **Which zone answers a note?** A sampler needs a rule for mapping a key to a
   zone. The obvious ones both fail the common case:
   - *Lowest matching zone wins.* Every zone defaults to the full key range, so
     the second sample a person loads would never be heard. "I loaded it and
     nothing happened" is the worst possible first experience.
   - *All matching zones layer.* Loading eight samples would play eight at once
     at eight times the level, which nobody asked for.
2. **What does an empty sampler sound like?** ADR-0090 §4 degrades a missing
   pad to its synthetic voice, and observes that "silence remains the right
   degrade for an instrument that has nothing to fall back to". A sampler is
   exactly that instrument.

The RT constraints are the existing ones: the callback allocates nothing, takes
no locks, and every render is bit-exact, so whatever rule is chosen has to be
evaluable from atomics in note-on and be deterministic.

## Decision

**Nearest root wins; a tie goes to the lower zone.** Among the zones that hold a
sample and whose key range contains the played note, the sampler picks the one
whose root note is closest. Exactly one zone sounds per note.

This makes the useful default work with no editing at all: eight zones that all
span the whole keyboard divide it by their root notes, so loading samples rooted
at C2, C4 and C6 gives a three-way split whose boundaries fall halfway between
the roots. One loaded sample plays across the whole keyboard, which is what a
person who loaded one sample expects. Narrowing `low_note`/`high_note` then
overrides the rule wherever a person wants an explicit map.

Tie-breaking on the lower index rather than, say, the most recently loaded zone
is what keeps the choice deterministic, and therefore keeps offline renders
bit-exact.

**The sampler ships with instruments in it.** Eight CC0 instruments are bundled
and loadable from the editor, on exactly the arrangement ADR-0090's drum kit
established: files embedded in the binary, staged to a temporary directory and
imported like any other, with `factory/instruments/PROVENANCE.md` recording
where each came from. Loading one is a single batch — the assets, the zone
assignments, the zones it empties and the controls it sets — and therefore a
single undo.

Seven of them are multisampled across three zones, which is the first real
exercise of the nearest-root rule: three recordings of one instrument two
octaves apart divide the keyboard between them with no range editing, and the
key map shows the division. They come from FreePats, whose banks are licensed
individually, so only its CC0 banks were taken and each one's CC0 statement is
recorded; its steel-string guitar is GPL and was left out for that reason.

Choosing them took more than reading their names. A sampler key has to be
one note: a file holding a phrase or a chord arrives transposed as a phrase or a
chord. The first set shipped two that were not — a guitar harmonics file with
five separate attacks, and a piano whose fundamental sits at F1, in the same
register as the bass beside it. Every candidate is now screened for attack count
and for pitch held over time before it is admitted, and what the screening
rejected is recorded next to what it kept.

Three corrections ride on the zone's own controls rather than on the audio, so
they stay visible and adjustable: the library documents no root note, so each
file's pitch was measured by autocorrelation and the remainder put in `tune`;
five unrelated recordings arrive at five levels, so each one's peak was measured
through the engine and levelled with `gain_db`; and each zone's range is reset
so the instrument covers the keyboard however the zone was left. All of the
measurements are in the provenance file.

Rendering the starter sounds instead — synthesizing them at import time, with no
files in the repository at all — was written first and then withdrawn. It
avoided a licence and 800 KB, and it could multisample each instrument across
three roots. It was dropped because it would have been a second mechanism for a
solved problem: the drum kit already bundles CC0 audio, and two ways of shipping
factory content is one more than the feature is worth.

**An empty zone is silent, and the editor says so.** The sampler has no
synthetic voice behind its zones. Because silence is indistinguishable from a
bug, the interface carries the explanation instead of the DSP:

- The key map colours every key with the zone that would sound it, so coverage —
  including a zone that no key reaches — is visible rather than inferred.
- A sampler with nothing loaded shows one line over the key map saying that a
  zone needs a sample.
- The chain strip shows each zone's file name, or "Empty", without opening the
  editor.

**The UI mirrors the rule rather than restating it.** `samplerZoneForNote` in
`deviceMath.ts` is the same rule as `Sampler::zone_for_note`, tested on both
sides against the same cases, on the repository's existing convention that
display math mirrors the processor.

**A media assignment carries only the parameters its own instrument needs.**
`load_instrument_sample` used to apply the drum kit's neutral pad parameters to
whatever instrument it addressed, keyed on the slot number alone. A sampler zone
means the same thing loaded or empty, so it wants none; more importantly, a
`kick_decay_ms` written onto a sampler would be accepted by the project (the
command bus only range-checks ids it knows) and would then fail processor
construction for the whole instance. The parameter set is now chosen from the
instance's plug-in id inside the facade, which is the layer that already reads
the project to do the assignment.

## Consequences

Positive:

- Multisampling works out of the box: load, set roots, play. The first-run path
  needs no range editing and no manual.
- The mapping rule is visible on the key map, so a surprising assignment is
  diagnosable by looking rather than by reasoning about precedence.
- One note plays one zone, so polyphony and level are predictable however many
  zones are loaded.
- Loading a sample into any future instrument no longer risks writing another
  instrument's parameters onto it.

Negative and follow-up:

- **No velocity layers and no round-robin.** One note picks one zone by pitch
  alone. Velocity switching would need a second axis on the same rule and is
  deliberately deferred.
- **No loop points.** `zoneN_loop` repeats the whole file while the key is held;
  a sustain loop inside the sample needs start/end frames, which are per-asset
  data rather than per-zone parameters and therefore a separate design.
- **Eight zones is a fixed ceiling**, chosen to keep the parameter catalog at 64
  entries. `MAX_PLUGIN_MEDIA_SLOTS` is 128, so raising it is a parameter-catalog
  change rather than a model change.
- **Three zones is a thin multisample.** Two octaves between roots means a key
  can still be an octave from the sample it plays, and a piano an octave up from
  its root does not sound like that piano. More zones cost repository size,
  which is why the line was drawn here rather than at semitone sampling.
- **No velocity layers**, so every starter instrument plays the same recording
  however hard it is struck; the banks have the layers, the sampler has nowhere
  to put them yet.
- Interpolation is linear, as the drum pads' already is. Transposing far above a
  zone's root will alias; a windowed-sinc reader is the fix if it matters.

## Alternatives Considered

**Fixed key bands per zone** (zone 1 owns the bottom octaves, and so on).
Rejected: loading a single sample would make most of the keyboard silent, which
is the same "nothing happened" failure by another route.

**Layer every matching zone.** Rejected: eight full-range zones would sum to
eight times the level, and no default would be safe.

**Most recently assigned zone wins.** Rejected: assignment order is not part of
the project model, so the rule would not survive a save/load round trip and
could not be evaluated from the RT processor's own state.

**A synthetic fallback voice, as `float.drums` has.** Rejected: a sampler that
makes a sound the person never loaded misrepresents what it is. The honest
answer to "no sample" is silence plus an interface that explains it — which
ADR-0090 anticipated for exactly this case.
