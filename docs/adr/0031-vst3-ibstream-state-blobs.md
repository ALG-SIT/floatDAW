# ADR-0031: VST3 IBStream State Blobs

## Status

Accepted

## Context

Phase 3 CLAP state uses content-addressed blobs under `blobs/plugin_state`. VST3 state is exposed as `IBStream`.

## Decision

Map `IComponent::getState` output to the existing `float-persist::store_plugin_state` BLAKE3 blob mechanism without an additional envelope. Restore by loading the verified blob bytes and passing them to `IComponent::setState`; when a controller exists, rewind the same stream and call `IEditController::setComponentState`.

## Consequences

- VST3 state blobs share the same content-addressed storage and undo/load semantics as CLAP state.
- The bridge test verifies AGain gain state: set gain, capture state, store/load BLAKE3 blob, restore into a new instance, and reproduce identical output.
