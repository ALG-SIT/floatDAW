# ADR-0012: Isolate the CLAP Dynamic-Loading Unsafe Boundary

- Status: Accepted
- Date: 2026-06-13
- Owners: Float DAW maintainers

## Context

`clack-host` provides safe lifecycle and processing wrappers, but loading a foreign
dynamic library requires the caller to trust its exported CLAP entry point and is
therefore an `unsafe` operation. Float workspace crates otherwise forbid unsafe code.

## Decision

Permit unsafe code only in `float-clap-host-adapter` and `float-self-clap`. The adapter's
single loading function owns the library entry for the complete instantiate, activate,
process, stop, deactivate, and destroy sequence. The self CLAP contains no handwritten
unsafe block; its `clack_export_entry!` macro generates the required C ABI entry.
Core, engine, DSP, plug-in model, persistence, Tool, and desktop crates continue to
forbid unsafe code.

## Consequences

- Dynamic-loader review is confined to one small adapter.
- CLAP processing and lifecycle use `clack-host` safe wrappers after entry loading.
- Arbitrary third-party binaries still require the isolated scanner and future
  sandbox policy before normal project acceptance.
