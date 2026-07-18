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
  | { type: "event"; event: DesktopEvent }
  | {
      type: "transport_ack";
      playing: boolean;
      positionSample: number;
      loopEnabled?: boolean;
      loopStart?: number;
      loopEnd?: number;
    }
  | { type: "busy"; busy: boolean }
  | { type: "error"; error: string | null };

export function reduceUiState(state: UiState, action: UiAction): UiState {
  switch (action.type) {
    case "loaded":
      return {
        ...state,
        project: action.project,
        drafts: action.drafts,
        transport: action.project.transport,
        backend: action.project.backend,
        error: null,
      };
    case "project":
      return {
        ...state,
        project: action.project,
        transport: action.project.transport,
        backend: action.project.backend,
        error: null,
      };
    case "event":
      if (action.event.type === "drafts_changed") {
        return { ...state, drafts: action.event.drafts };
      }
      if (action.event.type === "transport") {
        return { ...state, transport: action.event.transport };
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
        },
      };
    case "busy":
      return { ...state, busy: action.busy };
    case "error":
      return { ...state, error: action.error };
  }
}
