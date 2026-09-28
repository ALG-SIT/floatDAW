# ADR-0031: VST3 IBStream State Blobs

## Status

Accepted

## Context

Phase 3 CLAP state uses content-addressed blobs under `blobs/plugin_state`. VST3 state is exposed as `IBStream`.

## Decision

Map `IComponent::getState` output to the existing `float-persist::store_plugin_state` BLAKE3 blob mechanism without an additional envelope. Restore by loading the verified blob bytes and passing them to `IComponent::setState`; when a controller exists, rewind the same stream and call `IEditController::setComponentState`.

## Controller rejection during restore (2026-09-28)

Some installed VST3 plug-ins, including Raum on the tested Mac, restore the processor state but reject `IEditController::setComponentState` for the same bytes. A successful processor restore remains playable. The sandbox reports `ControllerStateRejected` separately, and graph compilation retains the plug-in with an available health state and a `plugin_controller_state_restore_failed` warning. A processor `setState` failure still makes the plug-in unavailable. The warning means controller/UI state may differ from the restored processor until the plug-in synchronizes it; the host does not claim a complete restore in this case.

## Consequences

- VST3 state blobs share the same content-addressed storage and undo/load semantics as CLAP state.
- The bridge test verifies AGain gain state: set gain, capture state, store/load BLAKE3 blob, restore into a new instance, and reproduce identical output.
