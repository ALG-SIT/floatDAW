# ADR-0024: VST3 SDK Adapter Binding Plan

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

Task 0018 needs real Steinberg VST3 SDK-backed plug-ins, but foreign C++ ABI code
must not enter the host audio process. The official VST3 SDK 3.8+ is MIT
licensed and remains the target dependency.

## Decision

Create a dedicated `float-vst3` crate as the only future VST3 SDK adapter
boundary. It is not linked by `float-engine`. The crate currently implements SDK
checkout discovery and typed unavailable errors. The actual SDK-backed
module-load, factory, component/controller, stream-state, and `processReplacing`
binding remains unimplemented.

The intended binding path is:

- build the official SDK examples with CMake outside the host process;
- link/load only from `float-plugin-host`;
- keep C++ ABI and unsafe wrapper code inside `float-vst3`;
- use SDK example plug-ins such as AGain for CI-reproducible validation.

## Consequences

- Host process still does not link or load VST3.
- SDK absence can surface as unavailable/degraded instead of a silent fake.
- Task 0018 did not complete the largest C++ integration step; follow-up work
  must implement and test the actual SDK ABI bridge.

