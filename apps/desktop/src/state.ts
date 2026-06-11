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
  | { type: "event"; event: DesktopEvent }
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
    case "event":
      if (action.event.type === "drafts_changed") {
        return { ...state, drafts: action.event.drafts };
      }
      if (action.event.type === "transport") {
        return { ...state, transport: action.event.transport };
      }
      if (action.event.type === "backend") {
        return { ...state, backend: action.event.backend };
      }
      return state;
    case "busy":
      return { ...state, busy: action.busy };
    case "error":
      return { ...state, error: action.error };
  }
}
