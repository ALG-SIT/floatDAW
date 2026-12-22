export type Actor =
  | { type: "user" }
  | { type: "ai"; session_id: string };

export type ActionSource = "ui" | "keyboard" | "midi" | "ai" | "mcp" | "macro";
export type ActionRisk = "safe" | "destructive" | "irreversible";

export interface ActionDefinition {
  id: string;
  label: string;
  description: string;
  command_kind: Command["kind"];
  scope: "project" | "track" | "clip" | "device" | "selection";
  parameters: { id: string; label: string; required: boolean }[];
  preconditions: { type: "command_available" | "target_exists"; scope?: string }[];
  risk: ActionRisk;
  undo_label: string;
  discoverability: "primary" | "contextual" | "advanced";
}

export interface ActionResult {
  transaction_id: string;
  action_id: string;
  source: ActionSource;
  base_snapshot_id: string;
  resulting_snapshot_id: string;
  changed_entities: DiffTarget[];
  undo_label: string;
  warnings: string[];
}

export interface DiffTarget {
  type: "project" | "media" | "track" | "clip" | "tempo_change" | "marker" | "effect" | "creative_intent";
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
  source: ActionSource;
  action_id: string;
  undo_label: string;
  /** Agent run whose edits undo together; absent for ordinary edits. */
  undo_group?: { id: string; label: string } | null;
  base_snapshot_id: string;
  resulting_snapshot_id: string;
}

// --- Clip model ---

export type ClipPlacement =
  | { type: "musical"; start: number }
  | { type: "absolute"; start: number };

export type ClipExtent =
  | { type: "musical"; len: number }
  | { type: "samples"; len: number };

export type FadeCurve = "linear" | "equal_power";

export interface Fade {
  len: DurationValue;
  curve: FadeCurve;
}

export interface ClipFades {
  fade_in: Fade | null;
  fade_out: Fade | null;
}

export type StretchMode =
  | { type: "none" }
  | { type: "rate"; value: number }
  | { type: "fit_musical_length" };

export type ClipContent =
  | {
      type: "audio";
      value: {
        media_id: string;
        source_start: number;
        source_len: number;
        stretch: StretchMode;
        pitch_semitones?: number;
        looped?: boolean;
      };
    }
  | { type: "midi"; value: MidiClipContent };

export interface MidiNote {
  /** Zero-based MIDI channel; omitted legacy notes use channel 0. */
  channel?: number;
  start: number;
  len: number;
  key: number;
  velocity: number;
}

export interface MidiEvent {
  channel?: number;
  at: number;
  kind: MidiEventKind;
}

export type MidiEventKind =
  | { kind: "pitch_bend"; value: number }
  | { kind: "control_change"; controller: number; value: number }
  | { kind: "channel_pressure"; value: number }
  | { kind: "program_change"; program: number };

export interface MidiClipContent {
  notes: MidiNote[];
  events?: MidiEvent[];
  local_start: number;
  local_len: number;
}

export interface ClipDetail {
  region_window?: { period: number | null; offset: number; extend_left: number | null; max_length: number | null };
  clip_id: string;
  placement: ClipPlacement;
  extent: ClipExtent;
  content: ClipContent;
  fades: ClipFades;
  gain_db: number;
  muted?: boolean;
  color?: string | null;
  reversed?: boolean;
}

// --- Track and project ---

export interface TrackDetail {
  track_id: string;
  kind: "audio" | "midi" | "bus" | "master";
  name: string;
  gain_db: number;
  pan: number;
  mute: boolean;
  solo: boolean;
  pitch_bend_range?: number;
  effects: EffectInstance[];
  plugin_health: PluginHealthView[];
  automation: AutomationLane[];
  clips: ClipDetail[];
}

export interface TrackMeterLevel {
  track_id: string;
  peak_l: number;
  peak_r: number;
}

export interface MasterMeterView {
  lufs_m: number;
  lufs_s: number;
  lufs_i: number;
  true_peak_db: number;
}

export interface GainReductionView {
  instance_id: string;
  gain_reduction_db: number;
}

export interface MasterSpectrumView {
  sample_rate: number;
  fft_size: number;
  bin_hz: number;
  magnitudes_db: number[];
}


export interface PluginBusPort {
  instance: string;
  bus: number;
}

export interface SendRoute {
  source: string;
  destination: string;
  gain: number;
  enabled: boolean;
  pre_fader: boolean;
  source_output?: PluginBusPort | null;
  destination_input?: PluginBusPort | null;
}

export interface PluginBusInfo {
  index: number;
  name: string;
  channels: number;
  active: boolean;
  main: boolean;
  sidechain: boolean;
}

export interface PluginBusLayout {
  instance_id: string;
  track_id: string;
  plugin_name: string;
  inputs: PluginBusInfo[];
  outputs: PluginBusInfo[];
  latency_samples: number;
}


export type PluginHealthStatus =
  | "available"
  | "bypassed_unhealthy"
  | "crashed"
  | "unavailable"
  | "intentionally_closed";

export interface PluginHealthView {
  instance_id: string;
  status: PluginHealthStatus;
  reason?: string | null;
  latency_clamped?: boolean;
  raw_latency?: number;
  underruns?: number;
}

export interface EffectInstance {
  id: string;
  plugin_id: { backend: "built_in" | "clap" | "vst3" | "au"; id: string };
  stable_slot_id: string;
  params: Record<string, number>;
  state_ref: { hash: string } | null;
  latency_samples: number;
  enabled: boolean;
}

export interface ParameterMetadata {
  id: string;
  name: string;
  unit: string;
  minimum: number;
  maximum: number;
  /** Value the engine uses while the parameter has never been set explicitly. */
  default_value: number;
  description: string;
}

/** Canonical native targets plus the legacy untagged plug-in representation. */
export type AutomationTarget =
  | { kind?: "plugin"; instance_id: string; stable_slot_id: string;
      plugin_id: { backend: string; id: string }; param_id: string }
  | { kind: "track_fader"; track: string }
  | { kind: "track_pan"; track: string };

export type AutomationCurve =
  | { curve: "linear" | "hold" }
  | { curve: "bezier"; tension: number };
export interface AutomationPoint {
  at: ClipPlacement;
  value: number;
  /** Omitted legacy points have a linear outgoing segment. */
  curve?: AutomationCurve;
}

export interface AutomationLane {
  id: string;
  target: AutomationTarget;
  timebase: "musical" | "absolute_sample";
  state:
    | { state: "active" }
    | { state: "orphaned_missing_target" }
    | { state: "suspended_by_user" }
    | { state: "incompatible_param"; reason: string };
  points: AutomationPoint[];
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
  loop_enabled: boolean;
  loop_start: number;
  loop_end: number;
  metronome_enabled: boolean;
  metronome_volume: number;
  plugin_state_capture_active?: boolean;
}

export interface InputDeviceInfo {
  id: string;
  name: string;
  is_default: boolean;
}

export interface RecordingStatus {
  /** Legacy snapshots omit this or use zero for mono. */
  capture_channels?: number;
  recording: boolean;
  /** Owner of the current or retryable take; present while a stopped take is still pending. */
  recording_session_id?: string | null;
  armed_track: string | null;
  input_source: string | null;
  input_level: number;
  received_note: number | null;
  preview_frames: number;
  preview_start_sample?: number;
  preview_bin_frames?: number;
  preview_peaks?: number[];
  /** MIDI monitor events dropped while forwarding a live recording take. */
  monitor_dropped_events: number;
  /** Event forwarding failures while monitoring a live recording take. */
  monitor_forward_failures: number;
  dropped_samples: number;
  count_in_bars: number;
  /** Last recording failure retained for the status surface. */
  recording_error?: string | null;
  /** Recoverable partial recording path, when finalization failed. */
  partial_file?: string | null;
}

export interface SrModeView {
  is_resampled: boolean;
  device_sr: number;
  project_sr: number;
}

export interface BackendStatus {
  state: string;
  detail: string;
  events: string[];
  sr_mode: SrModeView;
  actual_sample_rate?: number | null;
  actual_buffer_size?: number | null;
}

export type CompatibleAiProvider = { open_ai_compatible: { id: string; endpoint: string } } | { anthropic_compatible: { id: string; endpoint: string } };
export type NamedAiConnection = { name: string; provider: CompatibleAiProvider };

export interface AppSettings {
  general: {
    language: string;
    terminology_mode: "friendly" | "technical";
    /** Light/dark appearance; absent in settings saved before themes existed. */
    theme?: "system" | "light" | "dark";
    /** 詳細モードで新規MIDIトラックに入れる内蔵楽器ID（例 `float.piano`）。未設定・null は「なし」。 */
    default_instrument?: string | null;
  };
  audio: {
    output_device: string | null;
    master_output?: { mode: "stereo" | "mono"; first_channel: number };
    sample_rate: number | null;
    buffer_size: number | null;
    /** Linux capture period request. Absent or null uses 256 frames. */
    input_period_frames?: 256 | 512 | 1024 | null;
    default_input_device: string | null;
    metronome_volume: number;
  };
  library: { loop_folders: string[] };
  plugins?: PluginSettings;
  ai?: {
    provider: "ollama" | "lm_studio" | "gemini" | "chatgpt_plan" | "open_ai" | "anthropic" | CompatibleAiProvider | null;
    connections?: NamedAiConnection[];
    local_endpoints?: Partial<Record<"ollama" | "lm_studio", string>>;
    endpoint: string | null;
    model: string | null;
    timeout_seconds: number | null;
    /** Let reasoning-capable models think before answering and stream that thinking into the Partner panel. */
    partner_reasoning: boolean;
    /** Reasoning level chosen on the slider. Which levels exist comes from the backend per model. */
    partner_effort?: "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";
  };
}

export interface LoopEntry {
  id: string;
  name: string;
  path: string;
  folder: string;
  tags: string[];
}

export interface OutputDeviceView {
  id: string;
  name: string;
  is_default_output: boolean;
  max_output_channels: number | null;
}

export type MediaStorageMode =
  | "copied_original"
  | "external_original_with_proxy"
  | "proxy_only_recovered";

export interface MediaIssue {
  media_id: string;
  proxy_ref: string;
  proxy_missing: boolean;
  original_ref: string | null;
  original_missing: boolean;
  storage_mode: MediaStorageMode;
}

export interface MarkerDetail {
  id: string;
  name: string;
  position: ClipPlacement;
}

export type ScaleMode =
  | "major"
  | "natural_minor"
  | "harmonic_minor"
  | "melodic_minor"
  | "dorian"
  | "phrygian"
  | "lydian"
  | "mixolydian"
  | "locrian"
  | "major_pentatonic"
  | "minor_pentatonic"
  | "blues"
  | "whole_tone"
  | "chromatic";

export type ChordQuality =
  | "major"
  | "minor"
  | "diminished"
  | "augmented"
  | "sus2"
  | "sus4"
  | "power"
  | "major6"
  | "minor6"
  | "dominant7"
  | "major7"
  | "minor7"
  | "minor_major7"
  | "half_diminished7"
  | "diminished7"
  | "augmented7"
  | "dominant7_sus4";

export type Tension = "flat9" | "nine" | "sharp9" | "eleven" | "sharp11" | "flat13" | "thirteen";

export interface ChordSymbol {
  /** Root pitch class, 0 = C … 11 = B. */
  root: number;
  quality: ChordQuality;
  tensions?: Tension[];
  /** Slash bass pitch class when it differs from the root. */
  bass?: number | null;
}

export interface ChordEvent {
  id: string;
  /** Musical start tick on the project timeline. */
  start: number;
  /** Musical length in ticks (> 0). */
  length: number;
  symbol: ChordSymbol;
}

export interface KeySignature {
  id: string;
  /** Musical start tick; applies until the next key signature. */
  position: number;
  /** Tonic pitch class, 0 = C … 11 = B. */
  tonic: number;
  mode: ScaleMode;
}

export interface Harmony {
  key_signatures: KeySignature[];
  chords: ChordEvent[];
}

export type HarmonyFollowMode = "scale" | "chord" | "bass" | "parallel";

export interface TempoChange {
  id: string;
  start_beat: number;
  start_sample: number;
  bpm: number;
  curve: "constant";
}

export interface MeterSignature {
  numerator: number;
  denominator: number;
  beat_groups?: number[];
}

export interface MeterSegment {
  id: string;
  start_beat: number;
  time_signature: MeterSignature;
}

export interface TrackGroup { bus: string; members: string[]; collapsed: boolean }

export interface DesktopState {
  /** Stable identity; older backends only expose the document path. */
  project_id?: string;
  project_path: string;
  load_notice: string | null;
  revision: number;
  has_unsaved_changes: boolean;
  plugin_state_capture_deferred?: boolean;
  plugin_state_capture_incomplete?: boolean;
  save_status_sequence?: number;
  sample_rate: number;
  tempo_bpm: number;
  tempo_changes: TempoChange[];
  meter_segments: MeterSegment[];
  tracks: TrackDetail[];
  track_groups?: TrackGroup[];
  sends: SendRoute[];
  markers: MarkerDetail[];
  /** Key signatures and chord track. Older backends omit it. */
  harmony?: Harmony;
  history: HistoryEntry[];
  /** Live, unapplied operations in replay order; absent on older backends. */
  redo_history?: HistoryEntry[];
  /** Audit entries from `history.jsonl` recorded before this session; not undoable. */
  prior_history: PriorHistoryEntry[];
  /** True when the audit log was cut short by a corrupted line. */
  prior_history_truncated: boolean;
  can_undo: boolean;
  can_redo: boolean;
  transport: TransportView;
  backend: BackendStatus;
  media_issues: MediaIssue[];
  recording: RecordingStatus;
}

/**
 * One `history.jsonl` line written before this session opened the project.
 * The log records labels and command kinds only, so these entries can be shown
 * but never undone (v3 §8.1: audit aid, not a recovery path).
 */
export interface PriorHistoryEntry {
  history_entry_id: number;
  revision: number;
  actor: "user" | "ai";
  label: string;
  command_kinds: string[];
  timestamp: number;
}

export interface Draft {
  draft_id: string;
  session_id: string;
  label: string;
  base_revision: number;
  destructive: boolean;
  diff: StructuredDiff;
  created_at_ms: number;
  expires_at_ms: number;
  status: "pending" | "adopted" | "rejected" | "expired" | "outdated" | "failed" | "cancelled";
  execution_status: "queued" | "preparing" | "processing" | "preview_available" | "applying" | "applied" | "failed" | "cancelled" | "outdated";
  plan: { command_index: number; action_id: string; label: string; enabled: boolean; requires_command_indices?: number[] }[];
  scope_summary: string;
  strength: number;
  failure_reason?: string;
  loss_plugins?: string[];
  parent?: string;
  routing?: "replace" | "extend" | "adjust";
  intent_ref?: string;
  analysis_before?: AnalysisSummary;
  analysis_after?: AnalysisSummary;
  semantic_distance?: { nearest_distance: number | null };
}

export interface AnalysisSummary {
  loudness: {
    integrated_lufs: number | null;
    max_short_term_lufs: number | null;
    true_peak_dbtp: number;
  } | null;
  spectrum: {
    bands: {
      low_db: number;
      low_mid_db: number;
      mid_db: number;
      high_mid_db: number;
      high_db: number;
    };
    centroid_hz: number;
    crest_factor_db: number;
  } | null;
  /** Silence/clipping intervals as frame offsets from the rendered range start. */
  diagnostics?: {
    silence: { start_frame: number; end_frame: number }[];
    clipping: { start_frame: number; end_frame: number }[];
  } | null;
}

/** Result of the read-only `analyze_project` command. */
export interface ProjectAnalysisResult {
  /** Project revision the render was measured at. */
  revision: number;
  range: { start_sample: number; end_sample: number };
  project_end_sample: number;
  /** True when the requested range exceeded the render limit and was clamped. */
  truncated: boolean;
  fidelity: PreviewFidelity;
  analysis: AnalysisSummary & { sample_rate: number; channels: number; frames: number };
  /** Frame offsets are relative to the render, and label the centers of three-second windows. */
  short_term_series?: { first_frame: number; interval_frames: number; values: (number | null)[] };
  stereo: { correlation: number; width_db: number | null } | null;
}

export type PreviewFidelity =
  | { status: "full" }
  | { status: "degraded"; warnings: { code: string; instance_id: string | null }[] }
  | { status: "failed"; error: string };

export interface PreviewResult {
  range: { start_sample: number; end_sample: number };
  fidelity: PreviewFidelity;
  analysis: AnalysisSummary;
  /** Present for direct render_preview calls; compare previews load PCM lazily. */
  audio?: number[];
}

export interface ComparePreviewResult {
  fidelity: PreviewFidelity;
  delta: {
    integrated_lufs: number | null;
    true_peak_dbtp: number | null;
    band_energy_db: number[] | null;
    centroid_hz: number | null;
  };
  base: PreviewResult;
  proposed: PreviewResult;
}

export type AnalysisTarget =
  | { type: "clip"; clip_id: string }
  | { type: "track"; track_id: string }
  | { type: "range"; range: { start_sample: number; end_sample: number } };

export interface SemanticSearchResult {
  semantic_available: boolean;
  matches: { target: AnalysisTarget; distance: number }[];
}

export interface SemanticDiversifyResult {
  semantic_available: boolean;
  proposals: {
    draft_id: string;
    nearest_distance: number | null;
    diff: StructuredDiff;
  }[];
}

export interface DesktopSemanticSummary {
  semantic_available: boolean;
  similarity: SemanticSearchResult;
  diversification: SemanticDiversifyResult;
}

export interface Batch {
  label: string;
  commands: Command[];
}

export type Command =
  | { kind: "create_track_group"; payload: { bus: string; name: string; members: string[] } }
  | { kind: "ungroup_tracks"; payload: { bus: string } }
  | { kind: "set_track_group_collapsed"; payload: { bus: string; collapsed: boolean } }
  | {
      kind: "add_track";
      payload: { id: string; kind: "audio" | "midi" | "bus" | "master"; name: string };
    }
  | {
      kind: "add_clip";
      payload: {
        track: string;
        clip: string;
        placement: ClipPlacement;
        extent: ClipExtent;
        content: ClipContent;
      };
    }
  | {
      kind: "delete_track";
      payload: { track: string };
    }
  | {
      kind: "reorder_track";
      payload: { track: string; to_index: number };
    }
  | {
      kind: "rename_track";
      payload: { track: string; name: string };
    }
  | {
      kind: "set_track_param";
      payload: {
        track: string;
        value:
          | { type: "volume"; value: number }
          | { type: "pitch_bend_range"; value: number }
          | { type: "pan"; value: number }
          | { type: "mute"; value: boolean }
          | { type: "solo"; value: boolean };
      };
    }
  | {
      kind: "move_clip";
      // clip: ClipId, to: new placement, track: optional dest track (null keeps current)
      payload: { clip: string; to: ClipPlacement; track: string | null };
    }
  | {
      kind: "trim_clip";
      // clip: ClipId, edge: "start"|"end"|"loop_end", new_length: duration in extent domain
      payload: {
        clip: string;
        edge: "start" | "end" | "loop_end";
        new_length: DurationValue;
      };
    }
  | {
      kind: "split_clip";
      // clip: ClipId, right_clip: caller-allocated id for right half, at: relative split offset
      payload: {
        clip: string;
        right_clip: string;
        at: DurationValue;
      };
    }
  | {
      kind: "delete_clip";
      payload: { clip: string };
    }
  | {
      kind: "set_clip_gain";
      payload: { clip: string; gain: number };
    }
  | {
      kind: "set_fade";
      // fade: null clears the edge fade
      payload: { clip: string; edge: "start" | "end"; fade: Fade | null };
    }
  | {
      kind: "set_tempo";
      payload: { bpm: number; at: null };
    }
  | {
      kind: "add_tempo_change";
      payload: { id: string; position: number; bpm: number };
    }
  | {
      kind: "move_tempo_change";
      payload: { id: string; position: number };
    }
  | {
      kind: "set_tempo_change_bpm";
      payload: { id: string; bpm: number };
    }
  | {
      kind: "delete_tempo_change";
      payload: { id: string };
    }
  | {
      kind: "set_meter_change_value";
      payload: MeterSignature & { id: string };
    }
  | {
      kind: "set_clip_stretch";
      payload: {
        clip_id: string;
        mode: StretchMode;
        factor: number;
      };
    }
  | {
      kind: "set_clip_pitch";
      payload: { clip: string; semitones: number };
    }
  | {
      kind: "set_clip_loop";
      payload: { clip: string; looped: boolean };
    }
  | {
      kind: "add_notes";
      payload: { clip: string; notes: MidiNote[] };
    }
  | {
      kind: "delete_notes";
      payload: { clip: string; notes: MidiNote[] };
    }
  | {
      kind: "move_notes";
      payload: { clip: string; from: MidiNote[]; start: number };
    }
  | {
      kind: "resize_notes";
      payload: { clip: string; from: MidiNote[]; len: number };
    }
  | {
      kind: "set_note_velocity";
      payload: { clip: string; from: MidiNote[]; velocity: number };
    }
  | {
      kind: "insert_effect";
      payload: {
        track: string;
        instance: string;
        plugin_id: string;
        at: number;
      };
    }
  | {
      kind: "remove_effect";
      payload: { track: string; instance: string };
    }
  | {
      kind: "set_effect_param";
      payload: { instance: string; param_id: string; value: number };
    }
  | {
      kind: "set_effect_enabled";
      payload: { instance: string; enabled: boolean };
    }
  | {
      kind: "load_plugin_preset";
      payload: { instance: string; preset_ref: string };
    }
  | {
      kind: "replace_plugin_chain";
      payload: { track: string; plugin_ids: string[] };
    }
  | {
      kind: "reorder_plugin_chain";
      payload: { track: string; instances: string[] };
    }
  | {
      kind: "add_automation_point";
      payload: { target: string; at: ClipPlacement; value: number; curve?: AutomationCurve };
    }
  | {
      kind: "set_automation_curve";
      payload: { target: string; point_index: number; expected?: AutomationPoint; curve: AutomationCurve };
    }
  | {
      kind: "update_automation_point";
      payload: { target: string; point_index: number; expected: AutomationPoint; at: ClipPlacement; value: number };
    }
  | {
      kind: "delete_automation_point";
      payload: { target: string; point_index: number; expected: AutomationPoint };
    }
  | {
      kind: "clear_automation";
      payload: { target: string; range: DurationValue | null };
    }
  | {
      kind: "duplicate_clip";
      payload: {
        source_clip_id: string;
        clipboard?: { revision: number };
        new_clip_id: string;
        target_track_id: string;
        at: ClipPlacement;
      };
    }
  | {
      kind: "set_clip_muted";
      payload: { clip_id: string; muted: boolean };
    }
  | {
      kind: "set_clip_color";
      payload: { clip_id: string; color: string | null };
    }
  | {
      kind: "add_marker";
      payload: { marker_id: string; name: string; position: ClipPlacement };
    }
  | {
      kind: "move_marker";
      payload: { marker_id: string; position: ClipPlacement };
    }
  | {
      kind: "rename_marker";
      payload: { marker_id: string; name: string };
    }
  | {
      kind: "delete_marker";
      payload: { marker_id: string };
    }
  | {
      kind: "quantize_notes";
      payload: { clip_id: string; note_ids: MidiNote[]; grid: number; strength: number; swing?: number; quantize_end?: boolean };
    }
  | {
      kind: "transpose_notes";
      payload: { clip_id: string; note_ids: MidiNote[]; semitones: number };
    }
  | {
      kind: "humanize_notes";
      payload: {
        clip_id: string;
        note_ids: MidiNote[];
        timing_range: number;
        velocity_range: number;
        seed: number;
      };
    }
  | {
      kind: "legato_notes";
      payload: { clip_id: string; note_ids: MidiNote[] };
    }
  | {
      kind: "set_clip_reversed";
      payload: { clip_id: string; reversed: boolean };
    }
  | {
      kind: "upsert_chord";
      payload: { chord: ChordEvent };
    }
  | {
      kind: "delete_chord";
      payload: { chord_id: string };
    }
  | {
      kind: "replace_chords";
      payload: { start: number; end: number; chords: ChordEvent[] };
    }
  | {
      kind: "upsert_key_signature";
      payload: { key: KeySignature };
    }
  | {
      kind: "delete_key_signature";
      payload: { key_id: string };
    }
  | {
      kind: "conform_notes";
      payload: {
        clip_id: string;
        note_ids: MidiNote[];
        mode: HarmonyFollowMode;
        reference_root?: number | null;
      };
    }
  | {
      kind: "set_loop_region";
      payload: { enabled: boolean; start_sample: number; end_sample: number };
    }
  | {
      kind: "upsert_send";
      payload: {
        source: string;
        destination: string;
        gain: number;
        enabled: boolean;
        pre_fader: boolean;
        source_output?: PluginBusPort | null;
        destination_input?: PluginBusPort | null;
      };
    }
  | {
      kind: "remove_send";
      payload: { source: string; destination: string };
    }
  | {
      kind: "add_midi_events";
      payload: { clip: string; events: MidiEvent[] };
    }
  | {
      kind: "delete_midi_events";
      payload: { clip: string; indices: number[] };
    }
  | {
      kind: "move_midi_events";
      payload: { clip: string; indices: number[]; delta_ticks: number };
    }
  | {
      kind: "set_midi_event_value";
      payload: { clip: string; index: number; value: number };
    };

export type DurationValue =
  | { type: "musical"; value: number }
  | { type: "samples"; value: number };

export type DesktopEvent =
  | { type: "revision"; revision: number; summary: DiffSummary | null }
  | { type: "drafts_changed"; drafts: Draft[] }
  | { type: "transport"; transport: TransportView }
  | { type: "save_status"; status: Pick<DesktopState, "revision" | "save_status_sequence" | "has_unsaved_changes" | "plugin_state_capture_deferred" | "plugin_state_capture_incomplete"> }
  | { type: "plugin_health"; plugin_health: PluginHealthView[] }
  | { type: "backend"; backend: BackendStatus };

/** Native Tauri arguments; the automation bridge maps these to snake_case. */
export interface MidiExportArgs {
  outputPath: string;
  trackIds: string[];
  includeMuted: boolean;
  rangeKind: "all" | "loop";
  overwrite: boolean;
}

export interface MidiExportResult {
  path: string;
  revision: number;
  format: 1;
  ticks_per_quarter: 960;
  range: { start_tick: number; end_tick: number };
  tracks: { track_id: string; name: string; channel: number | null; notes: number; events: number }[];
  notes: number;
  bytes: number;
  blake3: string;
}

export interface ExportConfig {
  output_path: string;
  target_hz: number;
  bits_per_sample: number;
  range_kind: "all" | "loop";
  is_stem: boolean;
  tail_seconds: number;
}

export interface ExportProgress {
  progress: number;
  current_track: string | null;
  error: string | null;
  done: boolean;
  warnings: string[];
  readiness_notes: string[];
  degraded: boolean;
}

// --- Startup Hub contract types ---

export type StartupPhase = "hub" | "loading" | "ready" | "error";

export interface StartupState {
  phase: StartupPhase;
  error: string | null;
  non_interactive?: boolean;
}

export interface StartupProjectChoice {
  kind: "new" | "open";
  path?: string;
}

export interface RecentProject {
  path: string;
  name: string;
  last_opened_unix: number;
  available: boolean;
}

export interface TemplateItem {
  id: string;
  name: string;
  description: string;
  category?: "music" | "recording" | "beat" | "empty";
  bpm?: number;
  tracks?: number;
  badge?: string;
}

export interface SampleProjectItem {
  id: string;
  name: string;
  author?: string;
  description: string;
  genre?: string;
  path?: string;
  available?: boolean;
}

export interface ProjectTemplateEntry {
  id: string;
  name: string;
  description: string;
  factory_key: string | null;
  kind: "template" | "sample";
  user_created: boolean;
  required_plugins: string[];
}

// --- Standalone Plugin Editor contract types ---

export interface PluginEditorParameter {
  id: string;
  name: string;
  unit: string;
  minimum: number;
  maximum: number;
  default_value: number;
  value: number;
}

/** One filled media slot of a sample-playing instrument (ADR-0090). */
export interface PluginEditorMediaSlot {
  media_id: string;
  /** File name for display, without directories. */
  name: string;
}

export interface DrumEditorTrack {
  clips: Array<Pick<ClipDetail, "placement" | "extent" | "content" | "muted"> & { id: string }>;
  markers: MarkerDetail[];
  tempo_changes: TempoChange[];
  meter_segments: MeterSegment[];
}

export interface PluginEditorState {
  drum_track?: DrumEditorTrack;
  /** Cache invalidation token; older backends omit it. */
  graph_generation?: number;
  instance_id: string;
  name: string;
  plugin_id: { backend: string; id: string };
  enabled: boolean;
  revision: number;
  sample_rate: number;
  parameters: PluginEditorParameter[];
  note_range?: [number, number] | null;
  /** Media the instance plays, one entry per pad or zone; null where empty. */
  media_slots: (PluginEditorMediaSlot | null)[];
}

/** Live meters for one detached built-in device editor (`get_plugin_editor_meters`). */
export interface PluginEditorMeters {
  drum_peaks?: { pads_db: number[]; output_db: [number, number] };
  position_sample?: number;
  instance_id: string;
  /** Frames processed so far; unchanged between reads means the display is idle. */
  processed_frames: number;
  input_peak_db: number | null;
  output_peak_db: number | null;
  /** Positive gain reduction for compressor, limiter and gate devices. */
  gain_reduction_db: number | null;
  /** Pre/post analyzer bins from DC to 20 kHz, spectral devices only. */
  spectrum: { bin_hz: number; input_db: number[]; output_db: number[] } | null;
}

export interface OpenPluginEditorResult {
  kind: "generic" | "native";
  window_label: string | null;
}

// --- Plugin Discovery and Settings contract types ---

export interface PluginSettings {
  vst3_paths: string[];
  clap_paths: string[];
  disabled: string[];
}

export type PluginBackendKind = "builtin" | "clap" | "vst3" | "au";
/** ADR-0140: "experimental" is a confidence label; the feature set is identical. */
export type PluginSupportLevel = "stable" | "experimental" | "unsupported";
export type PluginRole = "effect" | "instrument" | "midi_effect";

export interface PluginCatalogEntry {
  /** Stable backend-qualified identifier (e.g. "builtin:float.synth", "vst3:FabFilter Pro-Q 3") */
  id: string;
  /** Backend discriminator */
  backend: PluginBackendKind;
  /** ADR-0140 confidence label for this backend on the running OS */
  support: PluginSupportLevel;
  /** Display name */
  name: string;
  /** Role / capability */
  role: PluginRole;
  /** Whether the backend currently reports the plug-in as available */
  available: boolean;
  /** Whether the user has enabled this plug-in */
  enabled: boolean;
  /** Optional source bundle path */
  bundle_path: string | null;
  /** Optional availability reason or failure detail */
  availability_reason?: string;
}

export type PluginScanPhase = "idle" | "scanning" | "ready" | "failed" | "timed_out";

export interface PluginScanStatus {
  phase: PluginScanPhase;
  /** The scan worker may remain active after the reporting deadline. */
  worker_running?: boolean;
  scan_id: number;
  pass_index: number;
  remaining_bundles: number | null;
  stop_reason: "no_progress" | "discovery_timeout" | "lock_timeout" | "worker_failed" | null;
  catalog_revision: number;
  discovered: number;
  stage: "discovering" | "validating" | null;
  error: string | null;
}

export interface PluginCatalogSnapshot {
  plugins: PluginCatalogEntry[];
  status: PluginScanStatus;
}
