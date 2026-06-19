# ADR-0026: Backend-Neutral Plug-in Parameter Address

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

0016 and 0017 left a known gap: RT plug-in events could address only built-in
parameters by enum variants. VST3 and CLAP need backend-native numeric parameter
ids without allocating on the callback path.

## Decision

Extend `RtPluginParameter` with numeric `ClapParamId(u32)` and
`Vst3ParamId(u32)` variants while retaining existing built-in variants. Overflow
mailboxes encode the address as a 64-bit value with a backend namespace in the
high bits and the native parameter id in the low bits.

`CompiledGraph` resolves built-in variants to existing string ids, sends
`ClapParamId` to retained CLAP chains, and sends `Vst3ParamId` to the sandbox
VST3 path.

## Consequences

- Sample-offset events can drive backend-native ids without heap allocation.
- Existing built-in automation and overflow coalescing behavior is preserved.
- Future SDK-backed VST3 can reuse the same event address form.

