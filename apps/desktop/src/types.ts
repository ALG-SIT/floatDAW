export type Actor =
  | { type: "user" }
  | { type: "ai"; session_id: string };

export interface DiffTarget {
  type: "project" | "media" | "track" | "clip";
  id?: string;
}

export interface DiffChange {
  target: DiffTarget;
  operation: "add" | "delete" | "set" | "move" | "split" | "trim" | "set_timebase";
  before: unknown | null;
  after: unknown | null;
  quantize_error_samples: number | null;
}

export interface StructuredDiff {
  changes: DiffChange[];
  impact: {
    affected_entities: number;
    destructive_effects: number;
  };
}

export interface DiffSummary {
  change_count: number;
  affected_entities: number;
  destructive_effects: number;
  operations: string[];
}

export interface HistoryEntry {
  history_entry_id: number;
  actor: Actor;
  label: string;
  timestamp: number;
  diff_summary: DiffSummary;
  diff: StructuredDiff;
}

export interface TrackDetail {
  track_id: string;
  kind: "audio" | "midi" | "bus" | "master";
  name: string;
  gain_db: number;
  pan: number;
  mute: boolean;
  solo: boolean;
  clips: Array<{ clip_id: string }>;
}

export interface MusicalPosition {
  bar: number;
  beat: number;
  tick: number;
}

export interface TransportView {
  playing: boolean;
  position_sample: number;
  musical: MusicalPosition;
}

export interface BackendStatus {
  state: string;
  detail: string;
  events: string[];
}

export interface DesktopState {
  project_path: string;
  load_notice: string | null;
  revision: number;
  sample_rate: number;
  tracks: TrackDetail[];
  history: HistoryEntry[];
  can_undo: boolean;
  can_redo: boolean;
  transport: TransportView;
  backend: BackendStatus;
}

export interface Draft {
  draft_id: string;
  session_id: string;
  label: string;
  base_revision: number;
  destructive: boolean;
  diff: StructuredDiff;
}

export interface Batch {
  label: string;
  commands: Command[];
}

export type Command =
  | {
      kind: "add_track";
      payload: { id: string; kind: "audio"; name: string };
    }
  | {
      kind: "delete_track";
      payload: { track: string };
    }
  | {
      kind: "set_track_param";
      payload: {
        track: string;
        value:
          | { type: "volume"; value: number }
          | { type: "pan"; value: number }
          | { type: "mute"; value: boolean }
          | { type: "solo"; value: boolean };
      };
    };

export type DesktopEvent =
  | { type: "revision"; revision: number; summary: DiffSummary | null }
  | { type: "drafts_changed"; drafts: Draft[] }
  | { type: "transport"; transport: TransportView }
  | { type: "backend"; backend: BackendStatus };
