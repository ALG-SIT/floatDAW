# ADR-0018: VST3 SDK Binding Choice

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

Steinberg VST 3 SDK 3.8 is now MIT licensed, removing the earlier license
barrier. Phase 4 still needs a binding strategy that keeps unsafe and C++ ABI
surface out of the Float host process.

## Decision

Use the official Steinberg VST 3 SDK 3.8+ inside the sandbox process, behind a
dedicated adapter crate, rather than treating the Phase 3 feasibility stand-in
as real VST3 support. Community `vst3-sys` bindings may be evaluated as an
implementation aid, but the compatibility target is the official SDK ABI and
sample plug-ins.

Task 0016 does not complete the SDK adapter. It only wires the first VST3
backend tenant name into the sandbox graph path.

## Consequences

- MIT licensing permits integration, subject to preserving license terms and
  respecting Steinberg trademark rules.
- Unsafe FFI remains quarantined in a future adapter crate.
- No SDK-backed VST3 acceptance is claimed until component/controller,
  processor setup, state streams, and sample plug-in processing are implemented.
