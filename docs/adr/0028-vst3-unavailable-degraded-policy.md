# ADR-0028: VST3 Unavailable/Degraded Policy

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

The deterministic sandbox fixture has a local equivalent. Real SDK-backed VST3
does not. Silently substituting silence or deterministic gain would make previews
look authoritative while not rendering the requested plug-in.

## Decision

Reserve `vst3:dev.floatdaw.sandbox-gain` for the future SDK-backed tenant. Until
that implementation exists, graph compilation emits `plugin_unavailable` and
bypasses the node, which surfaces as `PreviewFidelity::Degraded` through the
existing warning path.

The deterministic test fixture is renamed to the neutral
`builtin-test:dev.floatdaw.sandbox-gain` child tenant and
`dev.floatdaw.sandbox-gain-test` graph fixture id.

## Consequences

- Real VST3 absence is visible; no silent fake processor is inserted.
- Existing deterministic transport tests remain available under a non-VST3
  tenant name.
- UI-specific health surfacing remains task 0019.

