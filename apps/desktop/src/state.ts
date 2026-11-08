import type {
  BackendStatus,
  DesktopEvent,
  DesktopState,
  Draft,
  TransportView,
} from "./types";

export interface UiState {
  project: DesktopState | null;
  drafts: Draft[];
  transport: TransportView | null;
  backend: BackendStatus | null;
  busy: boolean;
  error: string | null;
}

export const initialUiState: UiState = {
  project: null,
  drafts: [],
  transport: null,
  backend: null,
  busy: false,
  error: null,
};

export type UiAction =
  | { type: "loaded"; project: DesktopState; drafts: Draft[] }
  | { type: "project"; project: DesktopState }
  | { type: "runtime_snapshot"; project: DesktopState }
  | { type: "event"; event: DesktopEvent }
  | {
      type: "transport_ack";
      playing: boolean;
      positionSample: number;
      loopEnabled?: boolean;
      loopStart?: number;
      loopEnd?: number;
      pluginStateCaptureActive?: boolean;
    }
  | { type: "busy"; busy: boolean }
  | { type: "error"; error: string | null };

function preserveNewerSaveStatus(current: DesktopState | null, incoming: DesktopState): DesktopState {
  if (!current || incoming.project_path !== current.project_path
    || (incoming.save_status_sequence ?? 0) >= (current.save_status_sequence ?? 0)) return incoming;
  return {
    ...incoming,
    save_status_sequence: current.save_status_sequence,
    has_unsaved_changes: current.has_unsaved_changes || incoming.revision !== current.revision,
    plugin_state_capture_deferred: current.plugin_state_capture_deferred,
    plugin_state_capture_incomplete: current.plugin_state_capture_incomplete,
  };
}

export function reduceUiState(state: UiState, action: UiAction): UiState {
  switch (action.type) {
    case "loaded":
      return {
        ...state,
        project: preserveNewerSaveStatus(state.project, action.project),
        drafts: action.drafts,
        transport: {
          ...action.project.transport,
          plugin_state_capture_active: action.project.transport.plugin_state_capture_active ?? false,
        },
        backend: action.project.backend,
        error: null,
      };
    case "project":
      return {
        ...state,
        project: preserveNewerSaveStatus(state.project, action.project),
        transport: {
          ...action.project.transport,
          plugin_state_capture_active: action.project.transport.plugin_state_capture_active ?? false,
        },
        backend: action.project.backend,
        error: null,
      };
    case "runtime_snapshot":
      if (!state.project || action.project.revision !== state.project.revision) {
        return state;
      }
      const runtimeSnapshotIsCurrent = (action.project.save_status_sequence ?? 0)
        >= (state.project.save_status_sequence ?? 0);
      return {
        ...state,
        project: {
          ...state.project,
          ...(runtimeSnapshotIsCurrent ? {
            recording: action.project.recording,
            has_unsaved_changes: action.project.has_unsaved_changes,
            plugin_state_capture_deferred: action.project.plugin_state_capture_deferred,
            plugin_state_capture_incomplete: action.project.plugin_state_capture_incomplete,
            save_status_sequence: action.project.save_status_sequence,
          } : {}),
        },
        transport: runtimeSnapshotIsCurrent ? {
          ...action.project.transport,
          plugin_state_capture_active: action.project.transport.plugin_state_capture_active ?? false,
        } : state.transport,
        backend: runtimeSnapshotIsCurrent ? action.project.backend : state.backend,
      };
    case "event":
      if (action.event.type === "save_status") {
        if (!state.project || action.event.status.revision !== state.project.revision) return state;
        if ((action.event.status.save_status_sequence ?? 0) < (state.project.save_status_sequence ?? 0)) return state;
        return { ...state, project: { ...state.project, ...action.event.status } };
      }
      if (action.event.type === "drafts_changed") {
        return { ...state, drafts: action.event.drafts };
      }
      if (action.event.type === "transport") {
        return {
          ...state,
          transport: {
            ...action.event.transport,
            plugin_state_capture_active: action.event.transport.plugin_state_capture_active ?? false,
          },
        };
      }
      if (action.event.type === "plugin_health") {
        if (!state.project) {
          return state;
        }
        const pluginHealth = action.event.plugin_health;
        return {
          ...state,
          project: {
            ...state.project,
            tracks: state.project.tracks.map((track) => {
              const instanceIds = new Set(track.effects.map((effect) => effect.id));
              return {
                ...track,
                plugin_health: pluginHealth.filter((entry) =>
                  instanceIds.has(entry.instance_id),
                ),
              };
            }),
          },
        };
      }
      if (action.event.type === "backend") {
        return { ...state, backend: action.event.backend };
      }
      return state;
    case "transport_ack":
      if (!state.transport) return state;
      return {
        ...state,
        transport: {
          ...state.transport,
          playing: action.playing,
          position_sample: action.positionSample,
          loop_enabled: action.loopEnabled !== undefined ? action.loopEnabled : state.transport.loop_enabled,
          loop_start: action.loopStart !== undefined ? action.loopStart : state.transport.loop_start,
          loop_end: action.loopEnd !== undefined ? action.loopEnd : state.transport.loop_end,
          plugin_state_capture_active:
            action.pluginStateCaptureActive !== undefined
              ? action.pluginStateCaptureActive
              : (state.transport.plugin_state_capture_active ?? false),
        },
      };
    case "busy":
      return { ...state, busy: action.busy };
    case "error":
      return { ...state, error: action.error };
  }
}
