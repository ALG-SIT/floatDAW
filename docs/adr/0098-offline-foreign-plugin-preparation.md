# ADR-0098: Prepare cold foreign processors before offline rendering

- Status: Accepted
- Date: 2026-10-03
- Amends: ADR-0094 offline instance pool and reset contract

## Context

The offline pool waited for sandbox health, then immediately rendered faster
than wall time. READY/heartbeat proves a responsive host, not completion of a
vendor's asynchronous preset or sample load. A saved Massive X Bassy Circuit
instance produced real-time audio but its first 192000-frame preview was silent;
a later render of the retained offline instance produced -17.96 LUFS.

The VST3 reset also cycled component activation before every pass. Deactivation
can release loaded vendor resources. It is a separate lifecycle operation from
resetting processing history; it must not be part of a routine offline reset.

## Decision

Keep the separate serialized offline pool. Before the first pass of each new
foreign processor, feed silent input buses at the project sample rate for a
five-second wall-time settling budget on the offline worker. All pending
processors share that budget; no project MIDI, automation, transport advance or
audio callback participates. Child main loops continue pumping messages. The
existing bounded per-block sandbox waits and health deadline still apply.
Export cancellation is checked during health waits and in at most 10ms slices
between preparation blocks; an in-flight child block retains its existing wait
deadline. Cancellation does not mark incomplete preparation as completed.

Track prepared identities by retained Arc identity, never by instance ID alone
or recycled raw addresses. Unchanged processors survive subsequent renders,
arrangement edits and stems. A changed state/parameter/configuration that causes
the compiler to create a new processor gets a new settling budget. Rebuild
graph-local staging before preparation, then reset render history so discarded
preparation output cannot shift the selected range.

VST3 routine reset calls setProcessing(false/true), preserving component
activation and state. Actual restartComponent requests that require activation
retain the existing full restart path. All-notes-off remains in the sandbox
reset. Built-in resets, graph processing and golden audio remain unchanged.
Steinberg documents internal delay reset on setProcessing(true) in the
[processor lifecycle](https://steinbergmedia.github.io/vst3_dev_portal/pages/Technical%2BDocumentation/API%2BDocumentation/Index.html).

There is no common vendor load-complete signal. Neither output silence, animated
restart flags nor state-size stability proves readiness. After the budget,
preview warnings and ExportProgress include
`plugin_load_readiness_unverified:<instance UUID>` for each enabled foreign
processor, including retained ones. Export's existing degraded flag means an
output with warnings; UI completion wording includes loading uncertainty.
A responsive loader that takes longer can still produce silence; the warning
must not be reported as detected readiness or bypass. Unhealthy hosts fail
explicitly. No vendor-specific preset or loading heuristic is introduced.

## Alternatives and limits

Eager background pools would compete with real-time startup and require separate
cancellation/version fences for edits and saved state. They do not prove readiness
and are deferred. Silence-based retries would reinterpret legitimately silent
instruments and repeat notes/automation; they are not used. Five seconds is a
bounded generic settling opportunity, not a guarantee for arbitrary libraries.
The cost occurs only for new foreign instances. Tests and installed-instrument
results must distinguish cold first passes from warm retries.

No CommandBus, persisted schema, RPC method, dependency or RT callback changes.
Parent and child should be rebuilt together to apply the VST3 reset change.

## Validation

Engine tests model availability changing after wall time since restoration,
check cold silence and first-render sound, retained output/identity, budget
warning and cancellation. SDK AGain state roundtrip includes repeated processing
resets. The unchanged golden_render_0082 gate checks built-in determinism.
Real cold preview/export measurements and unresolved limits are recorded in
`docs/reports/2026-10-03-offline-foreign-plugin-preparation.md`.
