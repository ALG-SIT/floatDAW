# ADR-0030: VST3 ABI Child Process Bridge

## Status

Accepted

## Context

VST3 uses a C++ COM-style ABI. The unsafe boundary must not enter the main audio engine process.

## Decision

Implement a C++ bridge inside `float-vst3` and call it only from `float-plugin-host` when that binary is built with `float-plugin-sandbox/vst3-child`.

The bridge owns:

- macOS bundle loading through `CFBundle` and `GetPluginFactory`;
- factory class enumeration and `IComponent` instantiation;
- `IEditController` creation and component/controller `IConnectionPoint` connection when available;
- `IAudioProcessor::setupProcessing` with `sampleRate=48000` and `maxSamplesPerBlock=128`;
- `IComponent::setActive` and `IAudioProcessor::process` with `AudioBusBuffers.channelBuffers32`;
- minimal parameter queue delivery for AGain gain parameter id `0`.

The host process only spawns `float-plugin-host` and exchanges audio through the existing shared-memory transport.

## Consequences

- `float-vst3` is the only crate allowed to override the workspace `unsafe_code = forbid` lint.
- `float-plugin-sandbox` keeps the VST3 child dependency behind the `vst3-child` feature.
- VST3 object/module reclamation is currently process-lifetime scoped in the child bridge to avoid SDK example teardown crashes in a minimal host.
