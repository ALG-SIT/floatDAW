---
name: sound-selection
description: Choose instruments, patches, articulation, and processing character to serve track roles and the production brief.
---

# Sound selection

Use when a track's instrument, patch, articulation, or character should change. Read its role, target register, section behavior, available instruments/plugins, and desired character. Prefer sounds usable in the actual runtime environment.

1. Check capabilities and offline/realtime rendering availability. Record fidelity and fallback limits.
2. Compare candidates on the same phrase and velocity range, in context and isolated where useful. Match loudness for timbral comparison, then assess actual mix level separately.
3. Evaluate attack, sustain, release, range, harmonic content, stereo character, and role. Consider whether voicing or articulation solves the problem more naturally than a patch change.
4. Check transitions and long notes for clicks, truncation, tails, and inconsistent articulation.
5. Record chosen sound identity and rationale, including unavailable dependencies. Re-render the ensemble.

Route balance problems to [mixing](../mixing/SKILL.md); route role/register conflicts to [arrangement](../arrangement/SKILL.md). Consult [evaluation](../evaluation/SKILL.md) for a comparable assessment method.

Inspect `get_factory_instrument_catalog` and `get_plugin_catalog` for available sounds. Fetch the schema before using `load_factory_instrument`, `load_factory_drum_kit`, `load_instrument_sample`, or `clear_instrument_sample`; persistent loads need the current project revision. `trigger_instrument_note` and `preview_plugin_editor_parameter` are temporary auditions, not saved changes: release auditioned notes and commit chosen parameters through Commands. A sound load invalidates earlier audio measurements; render and measure the new revision before claiming completion.
