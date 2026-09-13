import { ClipPreview } from "./components/ClipPreview";
import { SongOverview, SectionNavigator } from "./components/SongMap";
import { songMap, type SongSection } from "./songMap";
import { ProgressIndicator } from "./components/ProgressIndicator";
import { Icon } from "./components/Icon";
import GainReductionMeter from "./components/GainReductionMeter";
import EffectParamSlider from "./components/EffectParamSlider";
import { startAsyncPoll } from "./asyncPoll";
import { updateMetering } from "./meteringStore";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
} from "react";
import { initialUiState, reduceUiState } from "./state";
import Timeline, { TimelineRef } from "./Timeline";
import { PianoRoll } from "./PianoRoll";
import type { SnapMode } from "./arrangementEditing";
import Fader from "./components/Fader";
import Knob, { formatPan } from "./components/Knob";
import PeakMeter from "./components/PeakMeter";
import MasterMeter from "./components/MasterMeter";
import SpectrumAnalyzer from "./components/SpectrumAnalyzer";
import TrackHeader from "./components/TrackHeader";
import { trackColor } from "./components/trackColors";
import { RealtimeParamPreview } from "./realtimeParamPreview";
import SettingsModal from "./components/SettingsModal";
import { SaveTemplateModal } from "./components/SaveTemplateModal";
import { resolveLanguage, useI18n } from "./i18n";

export interface ChatMessage {
  id: string;
  role: "user" | "model";
  content: string;
  provider?: string;
  scope?: string;
  draftId?: string;
}
import { EmptyTimelinePrompt } from "./components/EmptyTimelinePrompt";
import { MarkdownMessage } from "./components/MarkdownMessage";
import { ContextInspector } from "./components/ContextInspector";
import type { InspectorSelection } from "./components/ContextInspector";
import { buildAbstractTrackBatch } from "./components/ContextInspector";
import type { AbstractControl } from "./components/ContextInspector";
import { ProjectStart } from "./components/ProjectStart";
import {
  markCommandIssued,
  markCommandSettled,
  markProjectionApplied,
  markProjectionReceived,
  markReactCommit,
  startUiHealthForwarding,
  setSyncStatusProvider,
} from "./uiHealth";
import { ResyncCoordinator } from "./resync";
import type { DesktopState as DesktopStateType } from "./types";
import { installTestHooks, shouldDeliverRevision, frontendDeliveryFrozen } from "./testHooks";
import { registerAutomationSource } from "./automationHooks";
import { runImportJob, type ImportProgressPayload } from "./importJob";
import type {
  Batch,
  ClipDetail,
  DesktopEvent,
  DesktopSemanticSummary,
  DesktopState,
  DiffChange,
  Draft,
  Fade,
  MediaIssue,
  MidiNote,
  ParameterMetadata,
  TrackDetail,
  ComparePreviewResult,
  PreviewResult,
  PluginHealthStatus,
  PluginHealthView,
  TrackMeterLevel,
  ExportConfig,
  ExportProgress,
  InputDeviceInfo,
  RecordingStatus,
  AppSettings,
  OutputDeviceView,
  MasterMeterView,
  GainReductionView,
  MasterSpectrumView,
  LoopEntry,
  PluginCatalogEntry,
} from "./types";
import { formatMusicalTick } from "./renderer";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * Maps a backend import stage to its translation key.
 *
 * Explicit rather than interpolated so an unrecognised stage from a newer backend renders
 * nothing instead of leaking a raw key like `import.stage.foo` into the UI.
 */
const IMPORT_STAGE_KEYS = {
  validate: "import.stage.validate",
  read: "import.stage.read",
  decode: "import.stage.decode",
  resample: "import.stage.resample",
  write_proxy: "import.stage.write_proxy",
  publish: "import.stage.publish",
  peaks: "import.stage.peaks",
  done: "import.stage.done",
  cancelled: "import.stage.cancelled",
  failed: "import.stage.failed",
} as const;

function importStageKey(stage: string): (typeof IMPORT_STAGE_KEYS)[keyof typeof IMPORT_STAGE_KEYS] | null {
  return (IMPORT_STAGE_KEYS as Record<string, (typeof IMPORT_STAGE_KEYS)[keyof typeof IMPORT_STAGE_KEYS]>)[stage] ?? null;
}

/**
 * Mints an import job id on the client.
 *
 * The id must exist before `invoke` so the progress listener can be registered first; see
 * `importFiles`. `crypto.randomUUID` is unavailable in some non-secure/test contexts, so a
 * non-cryptographic fallback is used — uniqueness within a session is all that is required.
 */
function newJobId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `job-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function actorLabel(actor: DesktopState["history"][number]["actor"]): string {
  return actor.type === "user" ? "User" : `AI · ${actor.session_id.slice(0, 8)}`;
}

function diffLine(change: DiffChange): string {
  const target = change.target.id
    ? `${change.target.type} ${change.target.id.slice(0, 8)}`
    : change.target.type;
  return `${change.operation} ${target}`;
}

function canRetryPlugin(status: PluginHealthStatus): boolean {
  return status === "crashed" || status === "unavailable";
}

export const MAX_PARALLEL_PROPOSALS_PER_INTENT = 3;
export const MAX_PREVIEW_CACHE_ENTRIES = 3;
export const MAX_PREVIEW_CACHE_BYTES = 512 * 1024 * 1024;

export function proposalBranchKey(draft: Draft): string {
  return draft.intent_ref ?? draft.draft_id;
}

export function calculateBrowserWidth(
  clientX: number,
  contextWidth: number,
  windowWidth: number,
  minCenterWidth: number = 520
): number {
  const maxAllowed = windowWidth - minCenterWidth - contextWidth;
  return Math.max(150, Math.min(400, maxAllowed, clientX));
}

export function calculateContextWidth(
  clientX: number,
  browserWidth: number,
  windowWidth: number,
  minCenterWidth: number = 520
): number {
  const maxAllowed = windowWidth - minCenterWidth - browserWidth;
  const desiredWidth = windowWidth - clientX;
  return Math.max(200, Math.min(600, maxAllowed, desiredWidth));
}

/** Bottom dock height the piano roll grows to when opened from the compact mixer layout. */
export const PIANO_ROLL_MIN_DOCK_HEIGHT = 420;

export function clampBottomHeight(
  value: unknown,
  editorHeight: number
): number {
  let num = Number(value);
  if (value === null || value === undefined || isNaN(num)) {
    num = 360;
  }
  const minHeight = 200; // dock >= 200px
  const availableHeight = editorHeight - 120;
  const maxHeight = Math.max(minHeight, availableHeight - 180); // timeline >= 180px
  return Math.max(minHeight, Math.min(maxHeight, num));
}

export class AiRequestGate {
  private activeRequestId: string | null = null;

  hasActive(): boolean {
    return this.activeRequestId !== null;
  }

  tryStart(requestId: string): boolean {
    if (this.activeRequestId !== null) return false;
    this.activeRequestId = requestId;
    return true;
  }

  cancel(): string | null {
    const requestId = this.activeRequestId;
    this.activeRequestId = null;
    return requestId;
  }

  isCurrent(requestId: string): boolean {
    return this.activeRequestId === requestId;
  }

  finish(requestId: string): boolean {
    if (!this.isCurrent(requestId)) return false;
    this.activeRequestId = null;
    return true;
  }
}

export function buildHttpMcpDescriptor(url: string | null, token: string | null): string {
  return JSON.stringify({
    type: "streamable-http",
    url: url ?? "http://127.0.0.1:PORT/mcp",
    headers: { Authorization: `Bearer ${token ?? "YOUR_TOKEN"}` },
  }, null, 2);
}

export function buildStdioMcpConfig(executablePath: string | null, projectPath: string | null): string {
  return JSON.stringify({
    mcpServers: {
      "float-daw": {
        command: executablePath ?? "float-desktop",
        args: ["--mcp-stdio", "--project", projectPath ?? "/path/to/project"],
      },
    },
  }, null, 2);
}

export function calculateGridColumns(params: {
  browserOpen: boolean;
  isNarrow: boolean;
  browserWidth: number;
  contextWidth: number;
}): {
  columns: string;
  showLeftResizer: boolean;
  showRightResizer: boolean;
} {
  let bWidth = 0;
  let cWidth = 0;
  let showLeft = false;
  let showRight = false;

  if (params.isNarrow) {
    if (params.browserOpen) {
      bWidth = params.browserWidth;
      cWidth = 0;
      showLeft = true;
      showRight = false;
    } else {
      bWidth = 0;
      cWidth = params.contextWidth;
      showLeft = false;
      showRight = true;
    }
  } else {
    if (params.browserOpen) {
      bWidth = params.browserWidth;
      cWidth = params.contextWidth;
      showLeft = true;
      showRight = true;
    } else {
      bWidth = 0;
      cWidth = params.contextWidth;
      showLeft = false;
      showRight = true;
    }
  }

  const leftResizerCol = showLeft ? "1px" : "0px";
  const rightResizerCol = showRight ? "1px" : "0px";

  const columns = `${bWidth}px ${leftResizerCol} minmax(520px, 1fr) ${rightResizerCol} ${cWidth}px`;

  return {
    columns,
    showLeftResizer: showLeft,
    showRightResizer: showRight,
  };
}

export function selectParallelProposalDrafts(drafts: Draft[]): Draft[] {
  const selected: Draft[] = [];
  const counts = new Map<string, number>();
  for (const draft of drafts) {
    const branch = proposalBranchKey(draft);
    const count = counts.get(branch) ?? 0;
    if (count >= MAX_PARALLEL_PROPOSALS_PER_INTENT) {
      continue;
    }
    counts.set(branch, count + 1);
    selected.push(draft);
  }
  return selected;
}

export function estimatePreviewCacheBytes(preview: ComparePreviewResult): number {
  return (preview.base.audio.length + preview.proposed.audio.length) * Float64Array.BYTES_PER_ELEMENT;
}

export function addPreviewToCacheBudget(
  current: Record<string, ComparePreviewResult>,
  draftId: string,
  preview: ComparePreviewResult,
): Record<string, ComparePreviewResult> {
  const entries = Object.entries({ ...current, [draftId]: preview });
  const retained: [string, ComparePreviewResult][] = [];
  let totalBytes = 0;
  for (const [id, cachedPreview] of entries.slice(-MAX_PREVIEW_CACHE_ENTRIES).reverse()) {
    const bytes = estimatePreviewCacheBytes(cachedPreview);
    if (retained.length < MAX_PREVIEW_CACHE_ENTRIES && totalBytes + bytes <= MAX_PREVIEW_CACHE_BYTES) {
      retained.push([id, cachedPreview]);
      totalBytes += bytes;
    }
  }
  return Object.fromEntries(retained.reverse());
}

export function PluginHealthIndicator({
  healthEntry,
}: {
  healthEntry?: PluginHealthView;
}) {
  const { t } = useI18n();
  const status = healthEntry?.status ?? "available";
  const isClamped = healthEntry?.latency_clamped ?? false;
  const rawLatency = healthEntry?.raw_latency ?? 0;

  const label = {
    available: t("plugin.healthAvailable"),
    bypassed_unhealthy: t("plugin.healthBypassed"),
    crashed: t("plugin.healthNotResponding"),
    unavailable: t("plugin.healthUnavailable"),
    intentionally_closed: t("plugin.healthClosed"),
  }[status];

  const detail = {
    available: t("plugin.healthDetailRunning"),
    bypassed_unhealthy: t("plugin.healthDetailBypassActive"),
    crashed: t("plugin.healthDetailCrashed"),
    unavailable: t("plugin.healthDetailMissing"),
    intentionally_closed: t("plugin.healthDetailClosed"),
  }[status];

  return (
    <span className={`plugin-health ${status}${isClamped ? " clamped" : ""}`}>
      {label} · {detail}
      {isClamped && t("plugin.latencyWarning", { rawLatency })}
    </span>
  );
}

type TrackParamValue =
  | { type: "volume"; value: number }
  | { type: "pan"; value: number }
  | { type: "mute"; value: boolean }
  | { type: "solo"; value: boolean };

interface HttpGrant {
  id: string;
  label: string;
}

interface ApprovedHttpGrant {
  grant: HttpGrant;
  token: string;
}

export interface EffectParameterView {
  paramId: string;
  metadata: ParameterMetadata;
  value: number;
}

function makeSetTrackCommand(
  track: string,
  value: TrackParamValue,
  trackName?: string,
): Batch {
  const paramLabel: Record<string, string> = {
    volume: "音量",
    pan: "パン",
    mute: "ミュート",
    solo: "ソロ",
  };
  const suffix = trackName ? `「${trackName}」の` : "";
  return {
    label: `${suffix}${paramLabel[value.type] ?? value.type}を変更`,
    commands: [{ kind: "set_track_param", payload: { track, value } }],
  };
}

export function metadataForEffect(
  effect: TrackDetail["effects"][number],
  metadata: ParameterMetadata[],
): EffectParameterView[] {
  const byParam = new Map<string, ParameterMetadata>();
  for (const item of metadata) {
    const prefix = `${effect.id}:`;
    if (item.id.startsWith(prefix)) {
      byParam.set(item.id.slice(prefix.length), item);
    }
  }
  for (const [paramId, value] of Object.entries(effect.params)) {
    if (!byParam.has(paramId)) {
      byParam.set(paramId, {
        id: paramId,
        name: paramId,
        unit: "plain",
        minimum: Math.min(0, value),
        maximum: Math.max(1, value),
        default_value: value,
        description: "",
      });
    }
  }
  return Array.from(byParam.entries()).map(([paramId, item]) => ({
    paramId,
    metadata: item,
    // A project stores only the parameters that were actually changed, so an
    // unset one must read as the engine's default and not as the range floor.
    value: effect.params[paramId] ?? item.default_value,
  }));
}

export function makeSetEffectParamCommand(
  effect: TrackDetail["effects"][number],
  paramId: string,
  value: number,
): Batch {
  return {
    label: `Set ${effect.plugin_id.id} ${paramId}`,
    commands: [
      {
        kind: "set_effect_param",
        payload: { instance: effect.id, param_id: paramId, value },
      },
    ],
  };
}

export const BUILTIN_EFFECT_CATALOG = [
  { id: "float.eq", key: "eq" },
  { id: "float.comp", key: "comp" },
  { id: "float.delay", key: "delay" },
  { id: "float.reverb", key: "reverb" },
  { id: "float.limiter", key: "limiter" },
  { id: "float.saturator", key: "saturator" },
  { id: "float.chorus", key: "chorus" },
  { id: "float.gate", key: "gate" },
] as const;

export function makeInsertBuiltinEffectCommand(
  trackId: string,
  pluginId: string,
  instanceId: string,
  at: number,
): Batch {
  return {
    label: `エフェクト「${pluginId}」を追加`,
    commands: [{ kind: "insert_effect", payload: { track: trackId, instance: instanceId, plugin_id: `builtin:${pluginId}`, at } }],
  };
}

export function makeInsertPluginCommand(
  trackId: string,
  pluginId: string,
  instanceId: string,
  at: number,
  pluginName?: string,
): Batch {
  return {
    label: `プラグイン「${pluginName || pluginId}」を追加`,
    commands: [
      {
        kind: "insert_effect",
        payload: {
          track: trackId,
          instance: instanceId,
          plugin_id: pluginId,
          at,
        },
      },
    ],
  };
}

export function makeAddMidiTrackWithInstrumentCommand(
  trackId: string,
  name: string,
  instrumentPluginId: string,
  instanceId: string,
): Batch {
  return {
    label: `MIDIトラック「${name}」を追加（${instrumentPluginId}）`,
    commands: [
      { kind: "add_track", payload: { id: trackId, kind: "midi", name } },
      {
        kind: "insert_effect",
        payload: {
          track: trackId,
          instance: instanceId,
          plugin_id: instrumentPluginId,
          at: 0,
        },
      },
    ],
  };
}

function commandPluginId(effect: TrackDetail["effects"][number]): string {
  const prefix = effect.plugin_id.backend === "built_in" ? "builtin" : effect.plugin_id.backend;
  return `${prefix}:${effect.plugin_id.id}`;
}

export function makeReplaceEffectChainCommand(
  track: TrackDetail,
  effects: TrackDetail["effects"],
  label: string,
): Batch {
  return {
    label,
    commands: [{ kind: "replace_plugin_chain", payload: { track: track.track_id, plugin_ids: effects.map(commandPluginId) } }],
  };
}

export function makeAddMidiTrackWithSynthCommand(
  trackId: string,
  name: string,
  synthInstanceId: string,
): Batch {
  return {
    label: `MIDIトラック「${name}」を追加（シンセ付き）`,
    commands: [
      { kind: "add_track", payload: { id: trackId, kind: "midi", name } },
      {
        kind: "insert_effect",
        payload: {
          track: trackId,
          instance: synthInstanceId,
          plugin_id: "builtin:float.synth",
          at: 0,
        },
      },
    ],
  };
}

const SYNTH_DEFAULTS: Record<string, number> = {
  waveform: 2,
  attack_ms: 10,
  decay_ms: 180,
  sustain: 0.7,
  release_ms: 350,
  filter_cutoff_hz: 8000,
  filter_resonance: 0.1,
  filter_env_amount: 0.25,
  velocity_sensitivity: 0.8,
  gain_db: -12,
};

export const SYNTH_PRESETS = [
  { id: "lead", values: { waveform: 2, attack_ms: 5, decay_ms: 120, sustain: 0.62, release_ms: 140, filter_cutoff_hz: 6500, filter_resonance: 0.32, filter_env_amount: 0.48, velocity_sensitivity: 0.75, gain_db: -13 } },
  { id: "bass", values: { waveform: 3, attack_ms: 3, decay_ms: 180, sustain: 0.68, release_ms: 120, filter_cutoff_hz: 620, filter_resonance: 0.28, filter_env_amount: 0.62, velocity_sensitivity: 0.65, gain_db: -10 } },
  { id: "pad", values: { waveform: 1, attack_ms: 850, decay_ms: 1200, sustain: 0.82, release_ms: 2400, filter_cutoff_hz: 3400, filter_resonance: 0.14, filter_env_amount: 0.3, velocity_sensitivity: 0.55, gain_db: -15 } },
  { id: "pluck", values: { waveform: 2, attack_ms: 1, decay_ms: 145, sustain: 0.08, release_ms: 110, filter_cutoff_hz: 2400, filter_resonance: 0.36, filter_env_amount: 0.9, velocity_sensitivity: 0.9, gain_db: -11 } },
  { id: "keys", values: { waveform: 0, attack_ms: 8, decay_ms: 420, sustain: 0.48, release_ms: 680, filter_cutoff_hz: 7200, filter_resonance: 0.08, filter_env_amount: 0.18, velocity_sensitivity: 0.95, gain_db: -9 } },
] as const;

export function makeSynthPresetCommand(
  effect: TrackDetail["effects"][number],
  preset: (typeof SYNTH_PRESETS)[number],
): Batch {
  return {
    label: `Load Float Synth ${preset.id} preset`,
    commands: Object.entries(preset.values).map(([paramId, value]) => ({
      kind: "set_effect_param" as const,
      payload: { instance: effect.id, param_id: paramId, value },
    })),
  };
}

function SynthDevice({
  effect,
  onApplyBatch,
}: {
  effect: TrackDetail["effects"][number];
  onApplyBatch: (batch: Batch) => Promise<boolean>;
}) {
  const { t } = useI18n();
  const value = (id: string) => effect.params[id] ?? SYNTH_DEFAULTS[id];
  const controls = [
    { id: "attack_ms", label: t("synth.attack"), min: 0.1, max: 5000, logarithmic: true },
    { id: "decay_ms", label: t("synth.decay"), min: 1, max: 5000, logarithmic: true },
    { id: "sustain", label: t("synth.sustain"), min: 0, max: 1 },
    { id: "release_ms", label: t("synth.release"), min: 1, max: 10000, logarithmic: true },
    { id: "filter_cutoff_hz", label: t("synth.cutoff"), min: 20, max: 20000, logarithmic: true },
    { id: "filter_resonance", label: t("synth.resonance"), min: 0, max: 1 },
    { id: "filter_env_amount", label: t("synth.filterEnv"), min: -1, max: 1 },
    { id: "velocity_sensitivity", label: t("synth.velocity"), min: 0, max: 1 },
    { id: "gain_db", label: t("synth.gain"), min: -60, max: 12 },
  ];
  const waveforms = ["sine", "triangle", "saw", "square"] as const;
  return <div className="synth-editor">
    <div className="synth-section">
      <span>{t("synth.waveform")}</span>
      <div className="synth-waveforms">{waveforms.map((waveform, index) => <button key={waveform} className={value("waveform") === index ? "active" : ""} onClick={() => onApplyBatch(makeSetEffectParamCommand(effect, "waveform", index))}>{t(`synth.waveform.${waveform}`)}</button>)}</div>
    </div>
    <div className="synth-presets"><span>{t("synth.presets")}</span>{SYNTH_PRESETS.map(preset => <button key={preset.id} onClick={() => onApplyBatch(makeSynthPresetCommand(effect, preset))}>{t(`synth.preset.${preset.id}`)}</button>)}</div>
    <div className="synth-controls">{controls.map(control => {
      return <EffectParamSlider key={`${effect.id}:${control.id}`} name={control.label} paramId={control.id}
        minimum={control.min} maximum={control.max} step={control.logarithmic ? 0.1 : 0.01}
        value={value(control.id)} defaultValue={SYNTH_DEFAULTS[control.id]} logarithmic={control.logarithmic}
        onCommit={(id, next) => onApplyBatch(makeSetEffectParamCommand(effect, id, next))} />;
    })}</div>
  </div>;
}

const PIANO_ROLL_TICK_STEP = 240_000;
const PIANO_ROLL_DEFAULT_LEN = 480_000;

export function makeAddNoteCommand(clipId: string, note: MidiNote): Batch {
  return {
    label: "MIDIノートを追加",
    commands: [{ kind: "add_notes", payload: { clip: clipId, notes: [note] } }],
  };
}

export function makeDeleteNoteCommand(clipId: string, note: MidiNote): Batch {
  return {
    label: "MIDIノートを削除",
    commands: [{ kind: "delete_notes", payload: { clip: clipId, notes: [note] } }],
  };
}

export function makeMoveNoteCommand(clipId: string, note: MidiNote, start: number): Batch {
  return {
    label: "MIDIノートを移動",
    commands: [{ kind: "move_notes", payload: { clip: clipId, from: [note], start } }],
  };
}

export function makeResizeNoteCommand(clipId: string, note: MidiNote, len: number): Batch {
  return {
    label: "MIDIノートの長さを変更",
    commands: [{ kind: "resize_notes", payload: { clip: clipId, from: [note], len } }],
  };
}

export function makeSetNoteVelocityCommand(
  clipId: string,
  note: MidiNote,
  velocity: number,
): Batch {
  return {
    label: "MIDIベロシティを設定",
    commands: [
      { kind: "set_note_velocity", payload: { clip: clipId, from: [note], velocity } },
    ],
  };
}

export function makeQuantizeNotesCommand(
  clipId: string,
  notes: MidiNote[],
  grid: number,
  strength: number,
): Batch {
  return {
    label: "MIDIノートをクオンタイズ",
    commands: [
      {
        kind: "quantize_notes",
        payload: { clip_id: clipId, note_ids: notes, grid, strength },
      },
    ],
  };
}

export function makeTransposeNotesCommand(
  clipId: string,
  notes: MidiNote[],
  semitones: number,
): Batch {
  return {
    label: `MIDIノートを${semitones >= 0 ? "+" : ""}${semitones}半音転調`,
    commands: [
      {
        kind: "transpose_notes",
        payload: { clip_id: clipId, note_ids: notes, semitones },
      },
    ],
  };
}

export function makeHumanizeNotesCommand(
  clipId: string,
  notes: MidiNote[],
  timingRange: number,
  velocityRange: number,
  seed: number,
): Batch {
  return {
    label: "MIDIノートをヒューマナイズ",
    commands: [
      {
        kind: "humanize_notes",
        payload: {
          clip_id: clipId,
          note_ids: notes,
          timing_range: timingRange,
          velocity_range: velocityRange,
          seed,
        },
      },
    ],
  };
}

export function makeLegatoNotesCommand(
  clipId: string,
  notes: MidiNote[],
): Batch {
  return {
    label: "MIDIノートをレガートに整形",
    commands: [
      {
        kind: "legato_notes",
        payload: { clip_id: clipId, note_ids: notes },
      },
    ],
  };
}

function fadeMs(fade: Fade | null, sampleRate: number): number {
  if (!fade || fade.len.type !== "samples") {
    return 0;
  }
  return Math.round((fade.len.value / sampleRate) * 1000);
}

function makeFade(ms: number, curve: Fade["curve"], sampleRate: number): Fade | null {
  if (!Number.isFinite(ms) || ms <= 0) {
    return null;
  }
  return {
    len: { type: "samples", value: Math.round((ms / 1000) * sampleRate) },
    curve,
  };
}

interface ClipInspectorProps {
  clip: ClipDetail;
  trackName: string;
  sampleRate: number;
  busy: boolean;
  onApplyBatch: (batch: Batch) => Promise<boolean>;
}



function ClipInspector({
  clip,
  trackName,
  sampleRate,
  busy,
  onApplyBatch,
}: ClipInspectorProps) {
  const { t } = useI18n();
  const [gain, setGain] = useState(clip.gain_db);
  const [fadeInMs, setFadeInMs] = useState(() => fadeMs(clip.fades.fade_in, sampleRate));
  const [fadeOutMs, setFadeOutMs] = useState(() => fadeMs(clip.fades.fade_out, sampleRate));
  const [fadeInCurve, setFadeInCurve] = useState<Fade["curve"]>(
    clip.fades.fade_in?.curve ?? "linear",
  );
  const [fadeOutCurve, setFadeOutCurve] = useState<Fade["curve"]>(
    clip.fades.fade_out?.curve ?? "equal_power",
  );
  const initialStretch = clip.content.type === "audio" ? clip.content.value.stretch : { type: "none" as const };
  const [stretchMode, setStretchMode] = useState(initialStretch.type);
  const [stretchFactor, setStretchFactor] = useState(
    initialStretch.type === "rate" ? initialStretch.value : 1,
  );
  const audioContent = clip.content.type === "audio" ? clip.content.value : null;
  const [pitchSemitones, setPitchSemitones] = useState(audioContent?.pitch_semitones ?? 0);

  const commitGain = async (next = gain) => {
    if (next !== clip.gain_db) {
      const applied = await onApplyBatch({
        label: "Set clip gain",
        commands: [
          { kind: "set_clip_gain", payload: { clip: clip.clip_id, gain: next } },
        ],
      });
      if (!applied) setGain(clip.gain_db);
    }
  };
  const commitFade = (edge: "start" | "end") => {
    const ms = edge === "start" ? fadeInMs : fadeOutMs;
    const curve = edge === "start" ? fadeInCurve : fadeOutCurve;
    onApplyBatch({
      label: edge === "start" ? "Set fade in" : "Set fade out",
      commands: [
        {
          kind: "set_fade",
          payload: {
            clip: clip.clip_id,
            edge,
            fade: makeFade(ms, curve, sampleRate),
          },
        },
      ],
    });
  };

  return (
    <section className="clip-inspector">
      <div className="section-heading">
        <div>
          <h2>{t("clip.title")}</h2>
          <span>
            {trackName} · {clip.clip_id.slice(0, 8)}
          </span>
        </div>
      </div>
      <div className="mix-grid">
        <div className="clip-gain-knob"><span>{t("track.gain")}</span>
          <Knob label={t("clip.gainLabel", { gain: gain.toFixed(1) })} value={gain} min={-60} max={12} step={0.5} defaultValue={0}
            disabled={busy} format={value => `${value.toFixed(1)} dB`} onChange={setGain} onCommit={commitGain} onCancel={() => setGain(clip.gain_db)} />
        </div>
        <label>
          <span>{t("clip.fadeIn")}</span>
          <input
            type="number"
            min="0"
            step="10"
            value={fadeInMs}
            disabled={busy}
            onChange={(event) => setFadeInMs(Number(event.target.value))}
            onBlur={() => commitFade("start")}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                commitFade("start");
              }
            }}
          />
        </label>
        <label>
          <span>{t("clip.fadeInCurve")}</span>
          <select
            value={fadeInCurve}
            disabled={busy}
            onChange={(event) => {
              setFadeInCurve(event.target.value as Fade["curve"]);
            }}
            onBlur={() => commitFade("start")}
          >
            <option value="linear">{t("clip.curveLinear")}</option>
            <option value="equal_power">{t("clip.curveEqualPower")}</option>
          </select>
        </label>
        <label>
          <span>{t("clip.fadeOut")}</span>
          <input
            type="number"
            min="0"
            step="10"
            value={fadeOutMs}
            disabled={busy}
            onChange={(event) => setFadeOutMs(Number(event.target.value))}
            onBlur={() => commitFade("end")}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                commitFade("end");
              }
            }}
          />
        </label>
        <label>
          <span>{t("clip.fadeOutCurve")}</span>
          <select
            value={fadeOutCurve}
            disabled={busy}
            onChange={(event) => {
              setFadeOutCurve(event.target.value as Fade["curve"]);
            }}
            onBlur={() => commitFade("end")}
          >
            <option value="linear">{t("clip.curveLinear")}</option>
            <option value="equal_power">{t("clip.curveEqualPower")}</option>
          </select>
        </label>
      </div>
      {clip.content.type === "audio" && (
        <details className="clip-advanced"><summary>{t("song.details")}</summary><div className="clip-advanced-fields">
          <label>
            <span>{t("clip.timeStretch")}</span>
            <select value={stretchMode} disabled={busy} onChange={(event) => setStretchMode(event.target.value as typeof stretchMode)}>
              <option value="none">{t("clip.stretchNone")}</option>
              <option value="rate">{t("clip.stretchFactor")}</option>
              <option value="fit_musical_length">{t("clip.stretchWarp")}</option>
            </select>
          </label>
          <label>
            <span>{t("clip.durationFactor")}</span>
            <input type="number" min="0.25" max="4" step="0.05" value={stretchFactor}
              disabled={busy || stretchMode !== "rate"}
              onChange={(event) => setStretchFactor(Number(event.target.value))} />
          </label>
          <button disabled={busy || !Number.isFinite(stretchFactor) || stretchFactor <= 0} onClick={() => onApplyBatch({
            label: "Set clip stretch",
            commands: [{ kind: "set_clip_stretch", payload: {
              clip_id: clip.clip_id,
              mode: stretchMode === "rate"
                ? { type: "rate", value: stretchFactor }
                : { type: stretchMode },
              factor: stretchFactor,
            } }],
          })}>{t("clip.applyStretch")}</button>
          <label>
            <span>{t("clip.pitchSemitones")}</span>
            <input type="number" min="-24" max="24" step="0.01" value={pitchSemitones}
              disabled={busy} onChange={(event) => setPitchSemitones(Number(event.target.value))} />
          </label>
          <button disabled={busy || !Number.isFinite(pitchSemitones) || pitchSemitones < -24 || pitchSemitones > 24}
            onClick={() => onApplyBatch({ label: "Set clip pitch", commands: [{ kind: "set_clip_pitch",
              payload: { clip: clip.clip_id, semitones: pitchSemitones } }] })}>
            {t("clip.applyPitch")}
          </button>
          <label>
            <input type="checkbox" checked={audioContent?.looped ?? false} disabled={busy}
              onChange={(event) => onApplyBatch({ label: "Set clip loop", commands: [{ kind: "set_clip_loop",
                payload: { clip: clip.clip_id, looped: event.target.checked } }] })} />
            <span>{t("clip.loopSource")}</span>
          </label>
          <button
            className="normalize-button"
            disabled={busy}
            onClick={async () => {
              const audioVal = clip.content.type === "audio" ? clip.content.value : null;
              if (!audioVal) return;
              try {
                const res = await invoke<{ data: number[] }>("query_peaks_with_coverage", {
                  mediaId: audioVal.media_id,
                  channel: 0,
                  startFrame: audioVal.source_start,
                  endFrame: audioVal.source_start + audioVal.source_len,
                  bins: 1,
                });
                let maxVal = 0.0;
                if (res && res.data) {
                  for (let i = 0; i < res.data.length; i += 2) {
                    const min = Math.abs(res.data[i]);
                    const max = Math.abs(res.data[i + 1]);
                    maxVal = Math.max(maxVal, min, max);
                  }
                }
                if (maxVal > 0.0001) {
                  const targetDb = 20 * Math.log10(1.0 / maxVal);
                  onApplyBatch({
                    label: "Normalize clip",
                    commands: [
                      {
                        kind: "set_clip_gain",
                        payload: { clip: clip.clip_id, gain: targetDb },
                      },
                    ],
                  });
                }
              } catch (err) {
                console.error("failed to query peaks for normalization:", err);
              }
            }}
          >
            {t("clip.normalize")}
          </button>
        </div></details>
      )}
    </section>
  );
}

interface MediaIssuesProps {
  issues: MediaIssue[];
  busy: boolean;
  onRelink: (mediaId: string) => void;
  onContinueWithProxy: (mediaId: string) => void;
}

function MediaIssuesBanner({
  issues,
  busy,
  onRelink,
  onContinueWithProxy,
}: MediaIssuesProps) {
  const { t } = useI18n();
  if (issues.length === 0) {
    return null;
  }
  return (
    <div className="notice media-issues">
      <strong>{t("media.missingHeader")}</strong>
      {issues.map((issue) => (
        <div className="media-issue-row" key={issue.media_id}>
          <span>
            {issue.original_missing ? t("media.originalMissing") : t("media.proxyMissing")} ·{" "}
            {issue.original_ref ?? issue.proxy_ref} ({issue.storage_mode})
          </span>
          {issue.original_missing && (
            <>
              <button disabled={busy} onClick={() => onRelink(issue.media_id)}>
                {t("media.relink")}
              </button>
              <button
                disabled={busy}
                className="secondary"
                onClick={() => onContinueWithProxy(issue.media_id)}
              >
                {t("media.continueWithProxy")}
              </button>
            </>
          )}
        </div>
      ))}
    </div>
  );
}

export default function App() {
  const [ui, dispatch] = useReducer(reduceUiState, initialUiState);
  const timelineRef = useRef<TimelineRef | null>(null);
  const pendingTimelineSource = useRef<"ui" | "keyboard">("ui");
  const { t, setLanguage } = useI18n();
  const [appSettings, setAppSettings] = useState<AppSettings | null>(null);
  const [showProjectStart, setShowProjectStart] = useState(true);
  const [loopEntries, setLoopEntries] = useState<LoopEntry[]>([]);
  const [aiPrompt, setAiPrompt] = useState("");
  const [aiAnnouncement, setAiAnnouncement] = useState("");
  const [chatMessages, setChatMessages] = useState<ChatMessage[]>([]);
  const chatViewportRef = useRef<HTMLDivElement | null>(null);
  const chatScrollRef = useRef({ follow: true, top: 0 });
  useEffect(() => {
    const viewport = chatViewportRef.current;
    if (viewport && chatScrollRef.current.follow) viewport.scrollTop = viewport.scrollHeight;
  }, [chatMessages]);
  const [aiGenerating, setAiGenerating] = useState(false);
  const [aiError, setAiError] = useState<string | null>(null);
  const [showCloudConsentWarning, setShowCloudConsentWarning] = useState(false);
  const [pendingPromptForConsent, setPendingPromptForConsent] = useState<string | null>(null);
  const [lastPrompt, setLastPrompt] = useState("");
  const aiRequestGateRef = useRef(new AiRequestGate());
  const [planSelections, setPlanSelections] = useState<Record<string, number[]>>({});
  const [planStrength, setPlanStrength] = useState<Record<string, number>>({});
  const [showSettings, setShowSettings] = useState(false);
  const [showShortcutsHelp, setShowShortcutsHelp] = useState(false);
  useEffect(() => {
    if (!showShortcutsHelp) return;
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    document.querySelector<HTMLButtonElement>(".settings-modal .close-button")?.focus();
    return () => previous?.focus();
  }, [showShortcutsHelp]);
  const [settingsBusy, setSettingsBusy] = useState(false);
  const [settingsNotice, setSettingsNotice] = useState<string | null>(null);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [outputDevices, setOutputDevices] = useState<OutputDeviceView[]>([]);
  const transport = ui.transport ?? ui.project?.transport;
  const tracks = ui.project?.tracks ?? [];
  const currentTracks = useRef(tracks);
  currentTracks.current = tracks;
  const history = ui.project?.history ?? [];
  const priorHistory = ui.project?.prior_history ?? [];
  const backend = ui.backend ?? ui.project?.backend;
  const [mixDraft, setMixDraft] = useState<Record<string, Partial<{ gain: number; pan: number }>>>({});
  const [sendsDraft, setSendsDraft] = useState<Record<string, number>>({});
  const [selectedClipIds, setSelectedClipIds] = useState<Set<string>>(() => new Set());
  const [lastSelectedClipId, setLastSelectedClipId] = useState<string | null>(null);
  const [snapMode, setSnapMode] = useState<SnapMode>("off");
  const [previews, setPreviews] = useState<Record<string, ComparePreviewResult>>({});
  const [httpGrants, setHttpGrants] = useState<HttpGrant[]>([]);
  const [newHttpToken, setNewHttpToken] = useState<string | null>(null);
  const [semanticSummary, setSemanticSummary] = useState<DesktopSemanticSummary | null>(null);
  const [parameterMetadata, setParameterMetadata] = useState<ParameterMetadata[]>([]);
  const [expandedTrackIds, setExpandedTrackIds] = useState<Set<string>>(() => new Set());
  const [refineFeedback, setRefineFeedback] = useState<Record<string, string>>({});
  const [refineRouting, setRefineRouting] = useState<Record<string, "replace" | "extend" | "adjust">>({});
  const [contextTab, setContextTab] = useState<"partner" | "inspector" | "history" | "analysis">("inspector");
  const [layoutProfile, setLayoutProfile] = useState<"compose" | "mix" | "partner">("compose");
  const [browserOpen, setBrowserOpen] = useState(false);
  const [contextOpen, setContextOpen] = useState(false);
  const [selectedSectionId, setSelectedSectionId] = useState<string | null>(null);
  const panelOpener = useRef<HTMLElement | null>(null);
  const closeContext = useCallback(() => { setContextOpen(false); panelOpener.current?.focus(); }, []);
  useEffect(() => {
    if (!contextOpen) return;
    document.querySelector<HTMLButtonElement>(".context-close")?.focus();
    const close = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) { event.preventDefault(); closeContext(); }
    };
    window.addEventListener("keydown", close);
    return () => window.removeEventListener("keydown", close);
  }, [contextOpen, closeContext]);
  const [browserWidth, setBrowserWidth] = useState(() => {
    const saved = localStorage.getItem("float-browser-width");
    if (saved) {
      const parsed = parseInt(saved, 10);
      if (!isNaN(parsed)) {
        return Math.max(150, Math.min(400, parsed));
      }
    }
    return 238;
  });
  const [contextWidth, setContextWidth] = useState(() => {
    const saved = localStorage.getItem("float-context-width");
    if (saved) {
      const parsed = parseInt(saved, 10);
      if (!isNaN(parsed)) {
        return Math.max(200, Math.min(600, parsed));
      }
    }
    return 356;
  });
  const [windowWidth, setWindowWidth] = useState(() => typeof window !== "undefined" ? window.innerWidth : 1200);
  const [windowHeight, setWindowHeight] = useState(() => typeof window !== "undefined" ? window.innerHeight : 800);

  // At compact desktop widths the library and Context Dock intentionally share
  // the side-panel slot. Contextual actions must therefore reveal the dock;
  // otherwise a successful action changes an invisible panel.
  const revealContextPanel = useCallback(
    (tab: "partner" | "inspector") => {
      panelOpener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setContextTab(tab);
      setContextOpen(true);
      if (windowWidth <= 1366) setBrowserOpen(false);
    },
    [windowWidth],
  );

  useEffect(() => {
    const handleResize = () => {
      setWindowWidth(window.innerWidth);
      setWindowHeight(window.innerHeight);
    };
    window.addEventListener("resize", handleResize);
    return () => {
      window.removeEventListener("resize", handleResize);
    };
  }, []);

  const [bottomHeight, setBottomHeight] = useState(() => {
    let saved: string | null = null;
    if (typeof window !== "undefined") {
      saved = localStorage.getItem("float-bottom-height");
    }
    const initialEditorHeight = typeof window !== "undefined" ? window.innerHeight : 800;
    return clampBottomHeight(saved ?? 270, initialEditorHeight);
  });

  useEffect(() => {
    const editorPane = document.querySelector(".editor-pane");
    const editorHeight = editorPane ? editorPane.getBoundingClientRect().height : windowHeight;
    const clamped = clampBottomHeight(bottomHeight, editorHeight);
    if (clamped !== bottomHeight) {
      setBottomHeight(clamped);
      localStorage.setItem("float-bottom-height", String(clamped));
    }
  }, [windowHeight, bottomHeight]);

  const leftResizingRef = useRef(false);
  const rightResizingRef = useRef(false);
  const bottomResizingRef = useRef(false);

  const handleLeftPointerDown = useCallback((e: React.PointerEvent) => {
    e.preventDefault();
    leftResizingRef.current = true;
    document.body.style.cursor = "ew-resize";
    document.body.style.userSelect = "none";
  }, []);

  const handleRightPointerDown = useCallback((e: React.PointerEvent) => {
    e.preventDefault();
    rightResizingRef.current = true;
    document.body.style.cursor = "ew-resize";
    document.body.style.userSelect = "none";
  }, []);

  const handleBottomPointerDown = useCallback((e: React.PointerEvent) => {
    e.preventDefault();
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch (err) {
      console.warn("setPointerCapture failed", err);
    }
    bottomResizingRef.current = true;
    document.body.style.cursor = "ns-resize";
    document.body.style.userSelect = "none";
  }, []);

  const handleBottomPointerUpOrCancel = useCallback((e: React.PointerEvent) => {
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    } catch (err) {
      // ignore
    }
    bottomResizingRef.current = false;
    document.body.style.cursor = "";
    document.body.style.userSelect = "";
  }, []);

  const isNarrow = windowWidth <= 1366;

  useEffect(() => {
    const handlePointerMove = (e: PointerEvent) => {
      if (leftResizingRef.current) {
        const newWidth = calculateBrowserWidth(e.clientX, isNarrow ? 0 : contextWidth, window.innerWidth);
        setBrowserWidth(newWidth);
        localStorage.setItem("float-browser-width", String(newWidth));
      } else if (rightResizingRef.current) {
        const newWidth = calculateContextWidth(e.clientX, (browserOpen && !isNarrow) ? browserWidth : 0, window.innerWidth);
        setContextWidth(newWidth);
        localStorage.setItem("float-context-width", String(newWidth));
      } else if (bottomResizingRef.current) {
        const newHeight = window.innerHeight - e.clientY;
        const editorPane = document.querySelector(".editor-pane");
        const editorHeight = editorPane ? editorPane.getBoundingClientRect().height : window.innerHeight;
        const clampedHeight = clampBottomHeight(newHeight, editorHeight);
        setBottomHeight(clampedHeight);
        localStorage.setItem("float-bottom-height", String(clampedHeight));
      }
    };

    const handlePointerUpOrCancel = () => {
      if (leftResizingRef.current || rightResizingRef.current || bottomResizingRef.current) {
        leftResizingRef.current = false;
        rightResizingRef.current = false;
        bottomResizingRef.current = false;
        document.body.style.cursor = "";
        document.body.style.userSelect = "";
      }
    };

    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", handlePointerUpOrCancel);
    window.addEventListener("pointercancel", handlePointerUpOrCancel);
    window.addEventListener("blur", handlePointerUpOrCancel);
    return () => {
      window.removeEventListener("pointermove", handlePointerMove);
      window.removeEventListener("pointerup", handlePointerUpOrCancel);
      window.removeEventListener("pointercancel", handlePointerUpOrCancel);
      window.removeEventListener("blur", handlePointerUpOrCancel);
      if (leftResizingRef.current || rightResizingRef.current || bottomResizingRef.current) {
        document.body.style.cursor = "";
        document.body.style.userSelect = "";
      }
    };
  }, [browserOpen, browserWidth, contextWidth, isNarrow, bottomHeight]);

  const handleLeftKeyDown = useCallback((e: React.KeyboardEvent) => {
    let nextWidth = browserWidth;
    if (e.key === "ArrowLeft") {
      nextWidth = Math.max(150, browserWidth - 10);
    } else if (e.key === "ArrowRight") {
      nextWidth = calculateBrowserWidth(browserWidth + 10, isNarrow ? 0 : contextWidth, window.innerWidth);
    } else {
      return;
    }
    e.preventDefault();
    setBrowserWidth(nextWidth);
    localStorage.setItem("float-browser-width", String(nextWidth));
  }, [browserWidth, contextWidth, isNarrow]);

  const handleRightKeyDown = useCallback((e: React.KeyboardEvent) => {
    let nextWidth = contextWidth;
    if (e.key === "ArrowLeft") {
      nextWidth = calculateContextWidth(window.innerWidth - (contextWidth + 10), (browserOpen && !isNarrow) ? browserWidth : 0, window.innerWidth);
    } else if (e.key === "ArrowRight") {
      nextWidth = Math.max(200, contextWidth - 10);
    } else {
      return;
    }
    e.preventDefault();
    setContextWidth(nextWidth);
    localStorage.setItem("float-context-width", String(nextWidth));
  }, [contextWidth, browserOpen, browserWidth, isNarrow]);

  const handleBottomKeyDown = useCallback((e: React.KeyboardEvent) => {
    const editorPane = document.querySelector(".editor-pane");
    const editorHeight = editorPane ? editorPane.getBoundingClientRect().height : window.innerHeight;

    let nextHeight = bottomHeight;
    if (e.key === "ArrowUp") {
      nextHeight = clampBottomHeight(bottomHeight + 10, editorHeight);
    } else if (e.key === "ArrowDown") {
      nextHeight = clampBottomHeight(bottomHeight - 10, editorHeight);
    } else {
      return;
    }
    e.preventDefault();
    setBottomHeight(nextHeight);
    localStorage.setItem("float-bottom-height", String(nextHeight));
  }, [bottomHeight]);

  const [paletteOpen, setPaletteOpen] = useState(false);
  const [paletteQuery, setPaletteQuery] = useState("");
  const [browserQuery, setBrowserQuery] = useState("");
  const [importActivity, setImportActivity] = useState<null | {
    fileName: string;
    current: number;
    total: number;
    jobId?: string;
    progress?: number;
    stage?: string;
  }>(null);
  const [selectedTrackId, setSelectedTrackId] = useState<string | null>(null);
  const [bottomTab, setBottomTab] = useState<"mixer" | "device" | "piano" | "clip">("clip");

  // Give the active editor room for its controls without squeezing labels to zero height.
  // The existing resizer still allows the user to choose a larger workspace.
  useEffect(() => {
    if (!["piano", "device", "mixer"].includes(bottomTab)) return;
    const editorPane = document.querySelector(".editor-pane");
    const editorHeight = editorPane ? editorPane.getBoundingClientRect().height : windowHeight;
    const target = clampBottomHeight(bottomTab === "piano" ? PIANO_ROLL_MIN_DOCK_HEIGHT : bottomTab === "device" ? 420 : 350, editorHeight);
    setBottomHeight((current) => (current < target ? target : current));
  }, [bottomTab, windowHeight]);

  const [effectBrowserOpen, setEffectBrowserOpen] = useState(false);
  const [showExportDialog, setShowExportDialog] = useState(false);
  const [exportConfig, setExportConfig] = useState<ExportConfig>({
    output_path: "",
    target_hz: 48000,
    bits_per_sample: 24,
    range_kind: "all",
    is_stem: false,
    tail_seconds: 2,
  });
  const [exportProgress, setExportProgress] = useState<ExportProgress | null>(null);
  const [isExporting, setIsExporting] = useState(false);
  const [exportProgressReceived, setExportProgressReceived] = useState(false);
  const [inputDevices, setInputDevices] = useState<InputDeviceInfo[]>([]);
  const [trackColors, setTrackColors] = useState<Record<string, string>>(() => {
    try {
      const saved = localStorage.getItem("float_track_colors");
      return saved ? JSON.parse(saved) : {};
    } catch {
      return {};
    }
  });
  const handleTrackColorChange = (trackId: string, color: string) => {
    setTrackColors((prev) => {
      const next = { ...prev, [trackId]: color };
      localStorage.setItem("float_track_colors", JSON.stringify(next));
      return next;
    });
  };
  const trackPreviews = useRef(new Map<string, RealtimeParamPreview<number>>());
  const effectCompositionRef = useRef<string | null>(null);

  const [selectedPreviewFile, setSelectedPreviewFile] = useState<string | null>(null);
  const [recentFiles, setRecentFiles] = useState<string[]>(() => {
    try {
      const stored = localStorage.getItem("float-daw-recent-previews");
      return stored ? JSON.parse(stored) : [];
    } catch {
      return [];
    }
  });

  const addRecentFile = useCallback((path: string) => {
    setRecentFiles((prev) => {
      const filtered = prev.filter((p) => p !== path);
      const next = [path, ...filtered].slice(0, 20);
      localStorage.setItem("float-daw-recent-previews", JSON.stringify(next));
      return next;
    });
  }, []);

  const clearRecentFiles = useCallback(() => {
    setRecentFiles([]);
    localStorage.removeItem("float-daw-recent-previews");
  }, []);

  const audioRef = useRef<HTMLAudioElement | null>(null);
  const [playingPreview, setPlayingPreview] = useState<string | null>(null);

  const playFilePreview = async (path: string) => {
    try {
      if (audioRef.current) {
        audioRef.current.pause();
      }
      const { convertFileSrc } = await import("@tauri-apps/api/core");
      const srcUrl = convertFileSrc(path);
      const audio = new Audio(srcUrl);
      audioRef.current = audio;
      setPlayingPreview(path);
      audio.onended = () => {
        setPlayingPreview(null);
      };
      audio.onerror = () => {
        setPlayingPreview(null);
        console.error("Audio playback error");
      };
      await audio.play();
    } catch (e) {
      console.error("Failed to play preview:", e);
      setPlayingPreview(null);
    }
  };

  const stopPreview = () => {
    if (audioRef.current) {
      audioRef.current.pause();
      audioRef.current = null;
    }
    setPlayingPreview(null);
  };

  const [mcpUrl, setMcpUrl] = useState<string | null>(null);
  const [mcpExecutablePath, setMcpExecutablePath] = useState<string | null>(null);
  const [mcpProjectPath, setMcpProjectPath] = useState<string | null>(null);
  const httpMcpDescriptor = useMemo(
    () => buildHttpMcpDescriptor(mcpUrl, newHttpToken),
    [mcpUrl, newHttpToken],
  );
  const stdioMcpConfig = useMemo(
    () => buildStdioMcpConfig(mcpExecutablePath, mcpProjectPath),
    [mcpExecutablePath, mcpProjectPath],
  );

  const refreshHttpGrants = useCallback(async () => {
    setHttpGrants(await invoke<HttpGrant[]>("list_http_grants"));
  }, []);

  useEffect(() => {
    const fetchMcpUrl = async () => {
      try {
        const info = await invoke<{
          url: string | null;
          executable_path: string | null;
          project_path: string | null;
        }>("mcp_endpoint_info");
        setMcpUrl(info.url);
        setMcpExecutablePath(info.executable_path);
        setMcpProjectPath(info.project_path);
      } catch (err) {
        console.error("Failed to fetch MCP endpoint info:", err);
      }
    };
    void fetchMcpUrl();
  }, []);

  useEffect(() => {
    registerAutomationSource(() => ({
      project: ui.project,
      transport: ui.transport ?? ui.project?.transport ?? null,
      selectedClipIds,
      selectedTrackId,
      backend,
      lastSelectedClipId,
      showProjectStart,
      showSettings,
      showShortcutsHelp,
      paletteOpen,
      browserOpen,
      contextTab,
      layoutProfile,
      settingsNotice,
      settingsError,
      aiError,
    }));
  }, [
    ui.project,
    ui.transport,
    selectedTrackId,
    backend,
    selectedClipIds,
    lastSelectedClipId,
    showProjectStart,
    showSettings,
    showShortcutsHelp,
    paletteOpen,
    browserOpen,
    contextTab,
    layoutProfile,
    settingsNotice,
    settingsError,
    aiError,
  ]);

  // Re-sync coordinator: the backend revision is authoritative; this owns the
  // local cursor and performs single-shot snapshot recovery whenever the
  // frontend may have fallen behind (missed events, suspension, focus/visibility
  // resume, subscription re-init). See resync.ts.
  const resyncRef = useRef<ResyncCoordinator<{ revision: number; project: DesktopStateType; drafts: Draft[] }> | null>(null);
  if (resyncRef.current === null) {
    resyncRef.current = new ResyncCoordinator(
      async () => {
        const [project, drafts] = await Promise.all([
          invoke<DesktopState>("query_state"),
          invoke<Draft[]>("list_drafts"),
        ]);
        return { revision: project.revision, project, drafts };
      },
      ({ project, drafts }) => {
        markProjectionApplied(project.revision);
        dispatch({ type: "loaded", project, drafts });
      },
      (event, detail) => {
        // Route resync lifecycle into the frontend diagnostic log.
        // (uiHealth pushes these to .floatdaw/frontend.log in test builds.)
        try {
          (window as unknown as { __FLOAT_RESYNC_LOG__?: (e: string, d: unknown) => void })
            .__FLOAT_RESYNC_LOG__?.(event, detail);
        } catch {
          /* logging is best-effort */
        }
      },
    );
    setSyncStatusProvider(() => resyncRef.current!.getStatus());
  }

  const refresh = useCallback(async () => {
    await resyncRef.current!.requestResync("event");
  }, []);

  // Resync failure UX: surface a non-modal banner only when reconciliation is
  // persistently failing (not for a single transient blip). A transient failure
  // recovers silently on the next trigger.
  const [syncBanner, setSyncBanner] = useState<null | "resyncing" | "stale">(null);
  useEffect(() => {
    let failingSince: number | null = null;
    const timer = window.setInterval(() => {
      const s = resyncRef.current!.getStatus();
      if (s.resyncState === "failed") {
        failingSince ??= Date.now();
        // Only show the stale banner after ~3s of continuous failure.
        setSyncBanner(Date.now() - failingSince > 3000 ? "stale" : null);
      } else {
        failingSince = null;
        setSyncBanner(null);
      }
    }, 1000);
    return () => window.clearInterval(timer);
  }, []);

  const retrySync = useCallback(() => {
    void resyncRef.current!.requestResync("manual");
  }, []);

  const refreshExpensiveMetadata = useCallback(async () => {
    const [semantic, parameters] = await Promise.all([
      invoke<DesktopSemanticSummary>("semantic_summary").catch(() => null),
      invoke<ParameterMetadata[]>("get_parameter_metadata").catch(() => []),
    ]);
    setSemanticSummary(semantic);
    setParameterMetadata(parameters);
  }, []);

  const run = useCallback(
    async (operation: () => Promise<unknown>, shouldRefresh = true): Promise<boolean> => {
      dispatch({ type: "busy", busy: true });
      dispatch({ type: "error", error: null });
      markCommandIssued();
      try {
        await operation();
        // In production, always refresh after a command. In test mode with the
        // delivery gate closed, skip it so the frontend genuinely stays behind
        // while the backend advances (Codex F5); resume then reconciles.
        if (shouldRefresh && !frontendDeliveryFrozen()) {
          await refresh();
        }
        return true;
      } catch (error) {
        dispatch({ type: "error", error: errorMessage(error) });
        return false;
      } finally {
        markCommandSettled();
        dispatch({ type: "busy", busy: false });
      }
    },
    [refresh],
  );

  const importFiles = useCallback(async (paths: string[], trackId: string | null, sample: number) => {
    if (paths.length === 0 || importActivity) return;
    // Import deliberately does NOT go through `run()`: that sets the global busy flag, which
    // disables the whole UI. An import can take tens of seconds, and the task requires the app
    // to stay operable while it runs. Errors and refreshes are handled per file instead.
    dispatch({ type: "error", error: null });
    try {
      for (const [index, path] of paths.entries()) {
        const fileName = path.split(/[/\\]/).pop() ?? path;
        // The client owns the job id so the listener can be installed before the backend has
        // any chance to emit. Minting it backend-side and returning it from `invoke` lost the
        // terminal event for fast (cache-hit) imports, hanging this promise forever.
        const jobId = newJobId();
        setImportActivity({ fileName, current: index + 1, total: paths.length, jobId, stage: "validate" });

        try {
          await runImportJob(
            {
              invoke: (command, args) => invoke(command, args),
              listen: (event, handler) => listen<ImportProgressPayload>(event, handler),
              onProgress: (payload) =>
                setImportActivity({
                  fileName,
                  current: index + 1,
                  total: paths.length,
                  jobId,
                  progress: payload.progress,
                  stage: payload.stage,
                }),
            },
            { path, trackId, startSample: sample, jobId },
          );
          addRecentFile(path);
          // Publish each file as it lands rather than after the whole batch, so a long
          // multi-file import shows finished clips as they arrive.
          if (!frontendDeliveryFrozen()) await refresh();
        } catch (error) {
          throw new Error(`${fileName}: ${errorMessage(error)}`);
        }
      }
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    } finally {
      setImportActivity(null);
    }
  }, [refresh, addRecentFile, importActivity]);

  const chooseAndImportAudio = useCallback(async (trackId: string | null = null) => {
    try {
      const path = await invoke<string | null>("pick_audio_file");
      if (path) await importFiles([path], trackId, transport?.position_sample ?? 0);
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    }
  }, [importFiles, transport?.position_sample]);

  const handleDroppedFiles = useCallback(async (paths: string[], trackId: string | null, sample: number) => {
    const target = trackId && tracks.find((track) => track.track_id === trackId)?.kind === "audio" ? trackId : null;
    await importFiles(paths, target, sample);
  }, [importFiles, tracks]);

  const applyBatch = useCallback(
    (batch: Batch, source: "ui" | "keyboard" | "midi" | "ai" | "mcp" | "macro" = "ui", actionId?: string, baseRevision?: number) =>
      run(() => invoke("apply_batch", { batch, source, actionId, baseRevision })),
    [run],
  );

  const [isSaving, setIsSaving] = useState(false);
  const [showSaveTemplate, setShowSaveTemplate] = useState(false);
  const [templateNotice, setTemplateNotice] = useState<string | null>(null);
  const saveGateRef = useRef(false);
  const saveProject = useCallback(async () => {
    if (saveGateRef.current) return;
    saveGateRef.current = true;
    setIsSaving(true);
    try {
      await run(async () => {
        await invoke("save_project");
        const project = await invoke<DesktopStateType>("query_state");
        markProjectionApplied(project.revision);
        dispatch({ type: "project", project });
      }, false);
    } finally {
      saveGateRef.current = false;
      setIsSaving(false);
    }
  }, [run]);

  const addAudioTrack = useCallback(async () => {
    const id = crypto.randomUUID();
    const name = `Audio ${tracks.length + 1}`;
    if (await applyBatch({ label: `オーディオトラック「${name}」を追加`, commands: [{ kind: "add_track", payload: { id, kind: "audio", name } }] })) {
      setSelectedTrackId(id);
    }
  }, [applyBatch, tracks.length]);

  const startRecordingFromEmpty = useCallback(async () => {
    const id = crypto.randomUUID();
    const name = `Audio ${tracks.length + 1}`;
    const created = await applyBatch({
      label: `録音用トラック「${name}」を追加`,
      commands: [{ kind: "add_track", payload: { id, kind: "audio", name } }],
    });
    if (!created) return;

    setSelectedTrackId(id);
    setSelectedClipIds(new Set());
    setLastSelectedClipId(null);
    await run(async () => {
      await invoke<RecordingStatus>("arm_recording", {
        track: id,
        inputSource: null,
        countInBars: ui.project?.recording.count_in_bars ?? 0,
      });
      return invoke<RecordingStatus>("start_recording");
    });
  }, [applyBatch, run, tracks.length, ui.project?.recording.count_in_bars]);

  // A layout profile is a workspace preset, not just a CSS width: switching to Mix brings the
  // mixer forward, Partner brings the AI dock forward, Compose restores the browser.
  const applyLayoutProfile = useCallback((profile: "compose" | "mix" | "partner") => {
    setLayoutProfile(profile);
    if (profile === "mix") {
      setBrowserOpen(false);
      setBottomTab("mixer");
      setContextOpen(false);
    } else if (profile === "partner") {
      setBrowserOpen(false);
      revealContextPanel("partner");
    } else {
      setBrowserOpen(true);
    }
  }, [revealContextPanel]);

  const addMidiTrack = useCallback(async () => {
    const id = crypto.randomUUID();
    if (await applyBatch(makeAddMidiTrackWithSynthCommand(id, `MIDI ${tracks.length + 1}`, crypto.randomUUID()))) {
      setSelectedTrackId(id);
    }
  }, [applyBatch, tracks.length]);

  const createMidiClip = useCallback(async (trackId: string, startSample: number) => {
    const clipId = crypto.randomUUID();
    const ok = await run(() => invoke("create_midi_clip", { trackId, clipId, startSample: Math.max(0, Math.round(startSample)), bars: 4 }));
    if (ok) {
      setSelectedTrackId(trackId);
      setSelectedClipIds(new Set([clipId]));
      setLastSelectedClipId(clipId);
      setBottomTab("piano");
    }
  }, [run]);

  const controlTransport = useCallback(async (action: "play" | "stop") => {
    const started = performance.now();
    // Transport is runtime-only: avoid the command busy state and the four-query project reload.
    // Apply the backend acknowledgement immediately instead of waiting for the 15 Hz event tick.
    try {
      const result = await invoke<{
        playing: boolean;
        position_sample: number;
        loop_enabled: boolean;
        loop_start: number;
        loop_end: number;
      }>("transport_control", {
        action: { action },
      });
      dispatch({
        type: "transport_ack",
        playing: result.playing,
        positionSample: result.position_sample,
        loopEnabled: result.loop_enabled,
        loopStart: result.loop_start,
        loopEnd: result.loop_end,
      });
      console.debug("transport latency", { action, invokeAckMs: performance.now() - started });
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    }
  }, []);

  const toggleLoop = useCallback(async (source: "ui" | "keyboard" = "ui") => {
    if (!transport) return;
    if (!transport.loop_enabled && transport.loop_start >= transport.loop_end) {
      dispatch({ type: "error", error: t("transport.loopRangeHint") });
      return;
    }
    void applyBatch({
      label: transport.loop_enabled ? "Disable loop" : "Enable loop",
      commands: [{
        kind: "set_loop_region",
        payload: {
          enabled: !transport.loop_enabled,
          start_sample: transport.loop_start,
          end_sample: transport.loop_end,
        }
      }]
    }, source, "command.set_loop_region", ui.project?.revision);
  }, [transport, applyBatch, ui.project?.revision, t]);

  const toggleMetronome = useCallback(async () => {
    if (!transport) return;
    try {
      const enabled = !transport.metronome_enabled;
      const volume = transport.metronome_volume;
      await invoke("set_metronome", { enabled, volume });
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    }
  }, [transport]);

  const updateMetronomeVolume = useCallback(async (volume: number): Promise<boolean> => {
    if (!transport) return false;
    try {
      await invoke("set_metronome", { enabled: transport.metronome_enabled, volume });
      return true;
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
      return false;
    }
  }, [transport]);

  const startExport = useCallback(async () => {
    let unlisten: (() => void) | undefined;
    try {
      setIsExporting(true);
      setExportProgressReceived(false);
      setExportProgress({
        progress: 0,
        current_track: null,
        error: null,
        done: false,
        warnings: [],
        degraded: false,
      });

      unlisten = await listen<ExportProgress>("float://export-progress", (event) => {
        setExportProgressReceived(true);
        setExportProgress(event.payload);
        if (event.payload.done) {
          setIsExporting(false);
          unlisten?.();
        }
      });

      await invoke("export_audio", {
        config: exportConfig,
      });
    } catch (error) {
      unlisten?.();
      setIsExporting(false);
      setExportProgress({
        progress: 0,
        current_track: null,
        error: errorMessage(error),
        done: true,
        warnings: [],
        degraded: false,
      });
    }
  }, [exportConfig]);

  const armTrack = useCallback(async (track: TrackDetail, source?: string) => {
    const current = ui.project?.recording;
    await invoke<RecordingStatus>("arm_recording", {
      track: current?.armed_track === track.track_id && source === undefined ? null : track.track_id,
      inputSource: source ?? current?.input_source ?? null,
      countInBars: current?.count_in_bars ?? 0,
    });
    await refresh();
  }, [refresh, ui.project?.recording]);

  const toggleRecording = useCallback(async () => {
    await run(() => invoke(ui.project?.recording.recording ? "stop_recording" : "start_recording"));
  }, [run, ui.project?.recording.recording]);


  const openSettings = useCallback(async () => {
    setSettingsError(null);
    setSettingsNotice(null);
    try {
      const [loaded, outputs, inputs] = await Promise.all([
        invoke<AppSettings>("get_app_settings"),
        invoke<OutputDeviceView[]>("output_devices").catch(() => [] as OutputDeviceView[]),
        invoke<InputDeviceInfo[]>("recording_inputs").catch(() => [] as InputDeviceInfo[]),
      ]);
      setAppSettings(loaded);
      setOutputDevices(outputs);
      setInputDevices(inputs);
    } catch (error) {
      setSettingsError(String(error));
    }
    setShowSettings(true);
  }, []);

  const persistSettings = useCallback(
    async (next: AppSettings, applyAudio: boolean) => {
      setAppSettings(next);
      setSettingsBusy(true);
      setSettingsError(null);
      setSettingsNotice(null);
      try {
        await invoke("set_app_settings", { settings: next, applyAudio });
        if (applyAudio) {
          setSettingsNotice(t("settings.applied"));
          await refresh();
        }
      } catch (error) {
        setSettingsError(t("settings.applyFailed", { message: String(error) }));
      } finally {
        setSettingsBusy(false);
      }
    },
    [refresh, t],
  );

  const handleOpenPluginEditor = useCallback(async (instanceId: string) => {
    try {
      await invoke("open_plugin_editor", { instanceId });
    } catch (error) {
      console.error("Failed to open plugin editor:", error);
    }
  }, []);

  const handleInsertPluginFromCatalog = useCallback(
    (plugin: PluginCatalogEntry) => {
      const currentSelectedTrack = tracks.find((track) => track.track_id === selectedTrackId) ?? null;
      const instanceId = crypto.randomUUID();

      if (plugin.role === "instrument") {
        if (currentSelectedTrack && currentSelectedTrack.kind === "midi") {
          const at = currentSelectedTrack.effects.length;
          void applyBatch(
            makeInsertPluginCommand(
              currentSelectedTrack.track_id,
              plugin.id,
              instanceId,
              at,
              plugin.name,
            ),
          );
        } else {
          // If no track or selected track is audio/bus, add a new MIDI track with this exact instrument
          const newTrackId = crypto.randomUUID();
          void applyBatch(
            makeAddMidiTrackWithInstrumentCommand(
              newTrackId,
              plugin.name || `MIDI ${tracks.length + 1}`,
              plugin.id,
              instanceId,
            ),
          );
        }
      } else {
        const targetTrack = currentSelectedTrack || tracks[0];
        if (targetTrack) {
          const at = targetTrack.effects.length;
          void applyBatch(
            makeInsertPluginCommand(
              targetTrack.track_id,
              plugin.id,
              instanceId,
              at,
              plugin.name,
            ),
          );
        }
      }

      setShowSettings(false);
    },
    [selectedTrackId, tracks, applyBatch],
  );

  useEffect(() => {
    // Cancellation + generation fencing (Codex F2): the async setup may resolve
    // `listen()` AFTER this effect has been torn down (StrictMode double-invoke,
    // HMR, reload). We (a) call the returned unlisten immediately if cancelled,
    // and (b) fence the callback on the subscription generation captured at
    // registration, so a stale listener never feeds a newer coordinator.
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    // Bounded retry for the *critical* subscription path (Codex F4): a single
    // transient failure must not leave the session with no revision stream.
    const withRetry = async (label: string, fn: () => Promise<void>, attempts = 5) => {
      for (let i = 0; i < attempts && !cancelled; i++) {
        try {
          await fn();
          return;
        } catch (error) {
          if (i === attempts - 1) throw error;
          const backoff = Math.min(2000, 150 * 2 ** i);
          resyncRef.current!.getStatus(); // touch (no-op) to keep import used
          console.warn(`setup: ${label} failed (attempt ${i + 1}), retrying in ${backoff}ms`, error);
          await new Promise((r) => setTimeout(r, backoff));
        }
      }
    };

    void (async () => {
      await withRetry("wait_until_ready", async () => {
        await invoke("wait_until_ready");
      });
      if (cancelled) return;
      void startUiHealthForwarding(invoke as (cmd: string, args?: Record<string, unknown>) => Promise<unknown>);

      // Register the listener BEFORE the heavy catch-up so no event is missed,
      // and fence it on this generation.
      const myGen = resyncRef.current!.newSubscriptionGeneration();
      await withRetry("subscribe", async () => {
        const un = await listen<DesktopEvent>("float://event", (message) => {
          if (cancelled || resyncRef.current!.getStatus().subscriptionGeneration !== myGen) {
            return; // stale listener from a torn-down/older generation
          }
          dispatch({ type: "event", event: message.payload });
          if (message.payload.type === "revision") {
            markProjectionReceived(message.payload.revision);
            void resyncRef.current!.onRevisionEvent(message.payload.revision, {
              emitted: message.payload.revision,
              deliver: shouldDeliverRevision,
            });
          }
          if (message.payload.type === "drafts_changed") {
            // Drafts are carried in the DraftsChanged event itself and applied
            // directly by the reducer above (dispatch { type: "event" }).
            // Do NOT route drafts through requestResync / applySnapshot: the
            // project snapshot's monotonic guard must not fence draft updates,
            // because drafts live in a separate generation/source from the
            // project revision (spec §A-8 / Codex F1 side-condition).
            // We only need to refresh effect metadata that depends on the
            // current draft composition (e.g. parameter lists).
            void refreshExpensiveMetadata();
          }
        });
        if (cancelled) {
          un();
          return;
        }
        unlisten = un;
        await invoke("subscribe_events");
      });
      if (cancelled) return;

      // Initial catch-up: the backend may have advanced before we subscribed.
      await resyncRef.current!.requestResync("resubscribe");

      // Non-critical metadata (best-effort; failures here don't lose the stream).
      await Promise.all([refresh(), refreshExpensiveMetadata()]).catch(() => {});
      setInputDevices(await invoke<InputDeviceInfo[]>("recording_inputs").catch(() => []));
      try {
        const loaded = await invoke<AppSettings>("get_app_settings");
        setAppSettings(loaded);
        setLanguage(resolveLanguage(loaded.general.language));
      } catch {
        /* settings backend unavailable (e.g. tests) */
      }
      setLoopEntries(await invoke<LoopEntry[]>("list_loop_library").catch(() => []));
      await refreshHttpGrants().catch(() => {});
      // Test-only: expose an explicit resume trigger.
      installTestHooks((reason) => void resyncRef.current!.requestResync(reason));
    })().catch((error) => {
      if (!cancelled) dispatch({ type: "error", error: errorMessage(error) });
    });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refresh, refreshExpensiveMetadata, refreshHttpGrants]);

  // Resume triggers: whenever the frontend may have missed events while it was
  // backgrounded/suspended, reconcile against the authoritative backend.
  useEffect(() => {
    const onFocus = () => {
      // The test gate models a fully suspended WebContent process. Incidental
      // runner focus must not wake that simulation before the test explicitly
      // reopens delivery and fires its resume trigger.
      if (!frontendDeliveryFrozen()) void resyncRef.current!.requestResyncDebounced("focus");
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible" && !frontendDeliveryFrozen()) {
        void resyncRef.current!.requestResyncDebounced("visibility");
      }
    };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVisibility);
    // Heartbeat-resume detector: if the animation-frame clock stalls (WebContent
    // suspended) and then resumes, recover once on the first live frame.
    let lastTick = Date.now();
    let rafId = 0;
    const STALL_MS = 2000;
    const tick = () => {
      const now = Date.now();
      if (now - lastTick > STALL_MS && !frontendDeliveryFrozen()) {
        void resyncRef.current!.requestResync("heartbeat-resume");
      }
      lastTick = now;
      rafId = requestAnimationFrame(tick);
    };
    rafId = requestAnimationFrame(tick);
    return () => {
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisibility);
      cancelAnimationFrame(rafId);
    };
  }, []);

  useEffect(() => {
    if (ui.project) markReactCommit(ui.project.revision);
  }, [ui.project]);

  useEffect(() => {
    if (!ui.project?.recording.recording) return;
    const timer = window.setInterval(() => void refresh(), 100);
    return () => window.clearInterval(timer);
  }, [refresh, ui.project?.recording.recording]);

  useEffect(() => {
    if (!ui.project) return;
    const composition = JSON.stringify(ui.project.tracks.map((track) =>
      track.effects.map((effect) => [effect.id, effect.plugin_id, effect.enabled])));
    if (effectCompositionRef.current === null) {
      effectCompositionRef.current = composition;
    } else if (effectCompositionRef.current !== composition) {
      effectCompositionRef.current = composition;
      void refreshExpensiveMetadata();
    }
  }, [refreshExpensiveMetadata, ui.project]);

  useEffect(() => {
    const handle = startAsyncPoll(
      async () => {
        const [levels, master, gainReduction, spectrum] = await Promise.all([
          invoke<TrackMeterLevel[]>("query_track_meters").catch(() => null),
          invoke<MasterMeterView>("query_master_meter").catch(() => null),
          invoke<GainReductionView[]>("query_gain_reduction_meters").catch(() => null),
          invoke<MasterSpectrumView>("query_master_spectrum").catch(() => null),
        ]);
        return { levels, master, gainReduction, spectrum };
      },
      {
        intervalMs: 100,
        enabled: ui.transport?.playing ?? false,
        onSuccess: ({ levels, master, gainReduction, spectrum }) => {
          const update: Partial<import("./meteringStore").MeteringData> = {};
          if (levels) update.tracks = Object.fromEntries(levels.map((level) => [level.track_id, [level.peak_l, level.peak_r]]));
          if (master) update.master = master;
          if (gainReduction) update.gainReduction = Object.fromEntries(gainReduction.map((gr) => [gr.instance_id, gr.gain_reduction_db]));
          if (spectrum) update.spectrum = spectrum;
          updateMetering(update);
        },
      }
    );
    return () => handle.stop();
  }, [ui.transport?.playing]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      const editing = target?.matches("input, textarea, select, [contenteditable='true']") ?? false;
      if (editing || event.isComposing) {
        if (event.key === "Escape") {
          setPaletteOpen(false);
          setShowShortcutsHelp(false);
          if (!isExporting) setShowExportDialog(false);
        }
        return;
      }

      const isCmdOrCtrl = event.metaKey || event.ctrlKey;

      if (event.code === "Space") {
        event.preventDefault();
        void controlTransport((ui.transport ?? ui.project?.transport)?.playing ? "stop" : "play");
        return;
      }

      if (event.key.toLowerCase() === "r" && !isCmdOrCtrl && !event.shiftKey) {
        event.preventDefault();
        void toggleRecording();
        return;
      }

      if (isCmdOrCtrl && event.key.toLowerCase() === "z") {
        event.preventDefault();
        void run(() => invoke(event.shiftKey ? "redo" : "undo"));
        return;
      }

      if (isCmdOrCtrl && event.key.toLowerCase() === "s") {
        event.preventDefault();
        void saveProject();
        return;
      }

      if (event.key === "Delete" || event.key === "Backspace") {
        event.preventDefault();
        pendingTimelineSource.current = "keyboard";
        timelineRef.current?.remove();
        return;
      }

      if (isCmdOrCtrl && event.key.toLowerCase() === "d") {
        event.preventDefault();
        pendingTimelineSource.current = "keyboard";
        timelineRef.current?.duplicate();
        return;
      }

      if (isCmdOrCtrl && event.key.toLowerCase() === "e") {
        event.preventDefault();
        pendingTimelineSource.current = "keyboard";
        timelineRef.current?.split();
        return;
      }

      if (event.key.toLowerCase() === "m" && !isCmdOrCtrl && !event.shiftKey) {
        event.preventDefault();
        const selectedTrack = tracks.find(track => track.track_id === selectedTrackId) ?? null;
        if (selectedTrack) {
          void applyBatch(makeSetTrackCommand(selectedTrack.track_id, { type: "mute", value: !selectedTrack.mute }, selectedTrack.name), "keyboard", "command.set_track_param", ui.project?.revision);
        }
        return;
      }

      if (event.key.toLowerCase() === "l" && !isCmdOrCtrl && !event.shiftKey) {
        event.preventDefault();
        void toggleLoop("keyboard");
        return;
      }

      if (event.key === "+" || event.key === "=") {
        event.preventDefault();
        timelineRef.current?.zoom(1 / 1.2);
        return;
      }

      if (event.key === "-") {
        event.preventDefault();
        timelineRef.current?.zoom(1.2);
        return;
      }

      if (event.key === "0" && !isCmdOrCtrl && !event.shiftKey) {
        event.preventDefault();
        void invoke("transport_control", { action: { action: "seek", sample: 0 } }).then(refresh);
        return;
      }

      if (event.shiftKey && event.key.toLowerCase() === "f") {
        event.preventDefault();
        timelineRef.current?.fit();
        return;
      }

      if (event.key === "?") {
        event.preventDefault();
        setShowShortcutsHelp(prev => !prev);
        return;
      }

      if (isCmdOrCtrl && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setPaletteOpen((open) => !open);
        return;
      }

      if (event.key === "Escape") {
        setPaletteOpen(false);
        setShowShortcutsHelp(false);
        if (!isExporting) setShowExportDialog(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [controlTransport, run, saveProject, ui.transport, ui.project?.transport, toggleRecording, selectedTrackId, tracks, applyBatch, toggleLoop, refresh, isExporting]);

  const pendingDrafts = ui.drafts.filter((draft) => draft.status === "pending");
  const visiblePendingDrafts = useMemo(
    () => selectParallelProposalDrafts(pendingDrafts),
    [pendingDrafts],
  );
  const inactiveDrafts = ui.drafts.filter((draft) => draft.status !== "pending");

  const playPreview = useCallback(
    async (preview: PreviewResult) => {
      const context = new AudioContext({ sampleRate: ui.project?.sample_rate });
      const frames = Math.floor(preview.audio.length / 2);
      const buffer = context.createBuffer(2, frames, ui.project?.sample_rate ?? 48_000);
      const left = buffer.getChannelData(0);
      const right = buffer.getChannelData(1);
      for (let frame = 0; frame < frames; frame += 1) {
        left[frame] = preview.audio[frame * 2] ?? 0;
        right[frame] = preview.audio[frame * 2 + 1] ?? 0;
      }
      const source = context.createBufferSource();
      source.buffer = buffer;
      source.connect(context.destination);
      source.addEventListener("ended", () => void context.close());
      source.start();
    },
    [ui.project?.sample_rate],
  );

  const pendingMix = useMemo(() => {
    const values: Record<string, { gain: number; pan: number }> = {};
    for (const track of tracks) {
      values[track.track_id] = {
        gain: mixDraft[track.track_id]?.gain ?? track.gain_db,
        pan: mixDraft[track.track_id]?.pan ?? track.pan,
      };
    }
    return values;
  }, [mixDraft, tracks]);

  const sendTrackPreview = (track: string, type: "volume" | "pan", value: number) =>
    invoke("preview_track_param", { track, value: { type, value } });

  const trackPreview = (track: string, type: "volume" | "pan") => {
    const key = `${track}:${type}`;
    let preview = trackPreviews.current.get(key);
    if (!preview) {
      preview = new RealtimeParamPreview<number>(
        value => sendTrackPreview(track, type, value),
        25,
      );
      trackPreviews.current.set(key, preview);
    }
    return preview;
  };

  const selectedClip = useMemo(() => {
    for (const track of tracks) {
      const clip = track.clips.find((candidate) => candidate.clip_id === lastSelectedClipId);
      if (clip) {
        return { track, clip };
      }
    }
    return null;
  }, [tracks, lastSelectedClipId]);

  const clearMixDraft = (trackId: string, type: "volume" | "pan", expected?: number) => {
    const field = type === "volume" ? "gain" : "pan";
    setMixDraft(current => {
      if (!current[trackId] || (expected !== undefined && current[trackId][field] !== expected)) return current;
      const entry = { ...current[trackId] };
      delete entry[field];
      const next = { ...current };
      if (Object.keys(entry).length) next[trackId] = entry;
      else delete next[trackId];
      return next;
    });
  };

  const commitMix = (track: TrackDetail, type: "volume" | "pan", nextValue?: number) => {
    const pending = pendingMix[track.track_id];
    const value = nextValue ?? (type === "volume" ? pending.gain : pending.pan);
    void trackPreview(track.track_id, type).commit(async () => {
      const applied = await applyBatch(makeSetTrackCommand(track.track_id, { type, value }, track.name));
      // A finished gesture must stop masking authoritative state, including Undo.
      // Keep a newer gesture (or the other parameter) if it arrived while committing.
      clearMixDraft(track.track_id, type, value);
      if (!applied) {
        const authoritative = currentTracks.current.find(candidate => candidate.track_id === track.track_id) ?? track;
        await sendTrackPreview(track.track_id, type, type === "volume" ? authoritative.gain_db : authoritative.pan);
      }
    }).catch(() => clearMixDraft(track.track_id, type, value));
  };

  const previewMix = (track: TrackDetail, type: "volume" | "pan", value: number) => {
    setMixDraft(current => ({ ...current, [track.track_id]: {
      ...current[track.track_id], [type === "volume" ? "gain" : "pan"]: value,
    } }));
    trackPreview(track.track_id, type).push(value);
  };

  const cancelMix = (track: TrackDetail, type: "volume" | "pan") => {
    clearMixDraft(track.track_id, type);
    const committed = type === "volume" ? track.gain_db : track.pan;
    void trackPreview(track.track_id, type).cancel(committed, value => sendTrackPreview(track.track_id, type, value));
  };

  const previewSendGain = (source: string, destination: string, gain: number) => {
    setSendsDraft(current => ({
      ...current,
      [`${source}:${destination}`]: gain,
    }));
  };

  const commitSendGain = (source: string, destination: string, gain: number, enabled: boolean, pre_fader: boolean) => {
    setSendsDraft(current => {
      const next = { ...current };
      delete next[`${source}:${destination}`];
      return next;
    });
    void applyBatch({
      label: "Set send gain",
      commands: [{
        kind: "upsert_send",
        payload: {
          source,
          destination,
          gain,
          enabled,
          pre_fader,
        }
      }]
    });
  };

  const cancelSendGain = (source: string, destination: string) => {
    setSendsDraft(current => {
      const next = { ...current };
      delete next[`${source}:${destination}`];
      return next;
    });
  };


  const selectedTrack = tracks.find(track => track.track_id === selectedTrackId) ?? null;
  const aiTargetTrack = selectedTrack ?? tracks.find((track) => track.kind === "audio") ?? tracks[0] ?? null;
  const aiTargetLabel = selectedClip
    ? `${selectedClip.track.name} · clip ${selectedClip.clip.clip_id.slice(0, 8)}`
    : aiTargetTrack?.name ?? t("aiDock.projectTarget");

  const startBeatProject = async () => {
    setShowProjectStart(false);
    const trackId = crypto.randomUUID();
    const created = await applyBatch(makeAddMidiTrackWithSynthCommand(trackId, "Beat", crypto.randomUUID()), "ui", "project.start_beat", ui.project?.revision);
    if (created) await createMidiClip(trackId, 0);
  };

  const startGuidedTemplate = async () => {
    setShowProjectStart(false);
    const trackId = crypto.randomUUID();
    const created = await applyBatch(makeAddMidiTrackWithSynthCommand(trackId, t("projectStart.guideTrack"), crypto.randomUUID()), "ui", "project.start_guided", ui.project?.revision);
    if (!created) return;
    await createMidiClip(trackId, 0);
    await applyBatch({
      label: t("projectStart.guideMarkersUndo"),
      commands: [
        { kind: "add_marker", payload: { marker_id: crypto.randomUUID(), name: t("projectStart.markerIntro"), position: { type: "musical", start: 0 } } },
        { kind: "add_marker", payload: { marker_id: crypto.randomUUID(), name: t("projectStart.markerVerse"), position: { type: "musical", start: 3_840_000 } } },
        { kind: "add_marker", payload: { marker_id: crypto.randomUUID(), name: t("projectStart.markerChorus"), position: { type: "musical", start: 7_680_000 } } },
      ],
    }, "ui", "template.guided_sections");
  };

  const refreshDraftProjection = async () => {
    const drafts = await invoke<Draft[]>("list_drafts");
    dispatch({ type: "event", event: { type: "drafts_changed", drafts } });
  };

  const handleCloudConsentAgree = async () => {
    setShowCloudConsentWarning(false);
    if (appSettings?.ai) {
      const updated = { ...appSettings, ai: { ...appSettings.ai, cloud_consent: true } };
      setAppSettings(updated);
      await persistSettings(updated, false);
    }
    if (pendingPromptForConsent) {
      void submitAiPrompt(pendingPromptForConsent);
      setPendingPromptForConsent(null);
    }
  };

  const cancelActiveAiRequest = async () => {
    const requestId = aiRequestGateRef.current.cancel();
    setAiGenerating(false);
    if (requestId) {
      try {
        await invoke("cancel_ai_request", { requestId });
      } catch (err) {
        console.error("Failed to cancel active AI request:", err);
      }
    }
  };

  const submitAiPrompt = async (overridePrompt?: string, retry = false) => {
    const prompt = (overridePrompt ?? aiPrompt).trim();
    if (!prompt || aiRequestGateRef.current.hasActive()) return;

    if (!appSettings?.ai?.provider) {
      setAiError(t("ai.errorNotConfigured"));
      return;
    }

    const provider = appSettings.ai.provider;
    const endpoint = appSettings.ai.endpoint;
    const model = appSettings.ai.model;
    const timeoutSeconds = appSettings.ai.timeout_seconds;
    const consent = appSettings.ai.cloud_consent;

    if (!model || model.trim() === "") {
      setAiError(t("ai.errorModelRequired"));
      return;
    }

    // Check cloud consent for Gemini
    if (provider === "gemini" && !consent) {
      setPendingPromptForConsent(prompt);
      setShowCloudConsentWarning(true);
      return;
    }

    // Determine target scope string for frontend logs
    const scopeStr = selectedClip
      ? t("ai.scopeClip", { id: selectedClip.clip.clip_id.slice(0, 8) })
      : aiTargetTrack
      ? t("ai.scopeTrack", { name: aiTargetTrack.name })
      : t("ai.scopeProject");

    const userMsgId = crypto.randomUUID();
    const newUserMsg: ChatMessage = {
      id: userMsgId,
      role: "user",
      content: prompt,
      provider,
      scope: scopeStr,
    };

    const reuseLastUserMessage = retry
      && chatMessages.at(-1)?.role === "user"
      && chatMessages.at(-1)?.content === prompt;
    const nextMessages = reuseLastUserMessage ? chatMessages : [...chatMessages, newUserMsg];
    if (!reuseLastUserMessage) setChatMessages(nextMessages);
    setAiPrompt("");
    setLastPrompt(prompt);
    chatScrollRef.current.follow = true;
    setAiGenerating(true);
    setAiError(null);

    const reqId = crypto.randomUUID();
    if (!aiRequestGateRef.current.tryStart(reqId)) return;

    try {
      const apiMessages = nextMessages.map((m) => ({
        role: m.role,
        content: m.content,
      }));

      const systemInstruction = `Please explain your mixing decisions, and then propose commands using the propose_commands tool.`;

      interface ChatAiResult {
        response: { text: string; proposed_batch: any };
        draft_id?: string;
        base_revision?: number;
      }

      const res = await invoke<ChatAiResult>("chat_ai", {
        requestId: reqId,
        provider,
        endpoint,
        model,
        messages: apiMessages,
        systemInstruction,
        timeoutSeconds,
        scopeTrackId: aiTargetTrack?.track_id || null,
        scopeClipId: selectedClip?.clip?.clip_id || null,
      });

      if (!aiRequestGateRef.current.isCurrent(reqId)) return;

      const modelMsg: ChatMessage = {
        id: crypto.randomUUID(),
        role: "model",
        content: res.response.text,
        provider,
        scope: scopeStr,
        draftId: res.draft_id,
      };

      setChatMessages((prev) => [...prev, modelMsg]);
      if (res.draft_id) {
        await refreshDraftProjection();
      }
    } catch (err) {
      if (!aiRequestGateRef.current.isCurrent(reqId)) return;
      const errStr = String(err);
      let userFriendlyError = t("ai.errorUnexpected");
      if (errStr.includes("timeout") || errStr.includes("timed out")) {
        userFriendlyError = t("ai.errorTimeout");
      } else if (errStr.includes("429")) {
        userFriendlyError = t("ai.errorRateLimit");
      } else if (errStr.includes("500") || errStr.includes("503") || errStr.includes("HTTP error: status 5")) {
        userFriendlyError = t("ai.errorServer");
      } else if (errStr.includes("invalid batch schema")) {
        userFriendlyError = t("ai.errorSchema");
      } else if (errStr.includes("cancelled")) {
        userFriendlyError = t("ai.errorCancelled");
      } else {
        userFriendlyError = t("ai.errorRequest", { message: errStr.substring(0, 120) });
      }
      setAiError(userFriendlyError);
    } finally {
      if (aiRequestGateRef.current.finish(reqId)) {
        setAiGenerating(false);
      }
    }
  };

  const addLoopFolder = async () => {
    try {
      setLoopEntries(await invoke<LoopEntry[]>("add_loop_folder"));
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    }
  };
  const normalizedBrowserQuery = browserQuery.trim().toLocaleLowerCase();
  const filteredTracks = normalizedBrowserQuery
    ? tracks.filter((track) => `${track.name} ${track.kind}`.toLocaleLowerCase().includes(normalizedBrowserQuery))
    : tracks;
  const filteredRecentFiles = normalizedBrowserQuery
    ? recentFiles.filter((path) => path.toLocaleLowerCase().includes(normalizedBrowserQuery))
    : recentFiles;
  const paletteCommands = [
    { label: "Import audio", icon: "fileAudio" as const, action: () => void chooseAndImportAudio() },
    { label: "Add audio track", icon: "audio" as const, action: () => void addAudioTrack() },
    { label: "Add MIDI track", icon: "instrument" as const, action: () => void addMidiTrack() },
    ...(selectedTrack?.kind === "midi" ? [{ label: "Create MIDI clip", icon: "instrument" as const, action: () => void createMidiClip(selectedTrack.track_id, transport?.position_sample ?? 0) }] : []),
    { label: "Save project", icon: "save" as const, action: () => void saveProject() },
    { label: t("app.saveAsTemplate"), icon: "template" as const, action: () => setShowSaveTemplate(true) },
    { label: "Ask Partner about selection", icon: "partner" as const, action: () => revealContextPanel("partner") },
    { label: browserOpen ? "Hide Library Browser" : "Show Library Browser", icon: "sidebar" as const, action: () => setBrowserOpen(!browserOpen) },
  ];
  const renameTrack = (track: TrackDetail, name: string) => void applyBatch({ label: `Rename ${track.name}`, commands: [{ kind: "rename_track", payload: { track: track.track_id, name } }] });

  const commitEffectParam = (
    effect: TrackDetail["effects"][number],
    paramId: string,
    value: number,
  ): Promise<boolean> => {
    return applyBatch(makeSetEffectParamCommand(effect, paramId, value));
  };

  if (!ui.project) {
    return (
      <main className="loading">
        <h1>Float DAW</h1>
        <p>{ui.error ?? "Opening project…"}</p>
        {ui.error && (
          <button onClick={() => window.location.reload()} className="retry-button" style={{ marginTop: "16px", padding: "8px 16px" }}>
            {t("error.retry")}
          </button>
        )}
      </main>
    );
  }

  const columns = "minmax(0, 1fr)";
  const showLeftResizer = false;
  const showRightResizer = false;
  const sections = songMap(ui.project).sections;
  const visibleSectionId = sections.some(section => section.id === selectedSectionId) ? selectedSectionId : null;
  const selectSection = (section: SongSection | null) => {
    setSelectedSectionId(section?.id ?? null);
    if (section) timelineRef.current?.focusRange(section.start, section.end);
    else timelineRef.current?.fit();
  };
  const detailVisible = bottomTab === "mixer" ? tracks.length > 0 : bottomTab === "device" ? !!selectedTrack : !!selectedClip;

  return (
    <main
      className={`app-shell song-map-shell detail-${bottomTab} profile-${layoutProfile}${contextOpen ? " context-open" : " context-closed"}${browserOpen ? " browser-open" : " browser-closed"}`}
      style={{ gridTemplateColumns: columns }}
    >
      {showProjectStart && tracks.length === 0 && (
        <ProjectStart
          busy={ui.busy}
          onRecord={() => { setShowProjectStart(false); void startRecordingFromEmpty(); }}
          onBeat={() => void startBeatProject()}
          onImport={() => { setShowProjectStart(false); void chooseAndImportAudio(); }}
          onMix={() => { setShowProjectStart(false); void chooseAndImportAudio(); }}
          onAskAI={() => { setShowProjectStart(false); revealContextPanel("partner"); }}
          onBlank={() => setShowProjectStart(false)}
          onGuidedTemplate={() => void startGuidedTemplate()}
        />
      )}
      <aside className="browser-pane" aria-label={t("browser.title")}>
        <div className="pane-header">
          <div className="pane-title">
            <span className="eyebrow">{t("browser.library")}</span>
            <h2>{t("browser.title")}</h2>
          </div>
          <button className="icon-button pane-close-btn" onClick={() => setBrowserOpen(false)} aria-label={t("browser.close")}><Icon name="close" /></button>
          <label className="search-field">
            <Icon name="search" />
            <input value={browserQuery} onChange={(event) => setBrowserQuery(event.target.value)} placeholder={t("browser.searchPlaceholder")} />
            <kbd>⌘F</kbd>
          </label>
        </div>
        <nav className="browser-tabs" aria-label="Browser categories">
          <button className="active">{t("browser.add")}</button><button>{t("browser.tabProject")}</button><button onClick={() => void addLoopFolder()}>{t("browser.loops")}</button>
        </nav>
        <div className="browser-tree">
          <p className="tree-label">{t("browser.addToProject")}</p>
          <div className="add-surface" aria-label={t("browser.addToProject")}>
            <button onClick={() => void startRecordingFromEmpty()}><Icon name="record" /><strong>{t("browser.record")}</strong></button>
            <button onClick={() => void chooseAndImportAudio()}><Icon name="fileAudio" /><strong>{t("browser.file")}</strong></button>
            <button onClick={() => void addMidiTrack()}><Icon name="instrument" /><strong>{t("browser.instrument")}</strong></button>
            <button onClick={() => void addLoopFolder()}><Icon name="loop" /><strong>{t("browser.loops")}</strong></button>
          </div>
          <p className="tree-label">{t("browser.loopLibrary")}</p>
          <div className="loop-library">
            {loopEntries.length === 0 ? (
              <button className="loop-library-empty" onClick={() => void addLoopFolder()}>{t("browser.chooseLoopFolder")}</button>
            ) : loopEntries.slice(0, 50).map((loop) => (
              <article key={loop.id} className="loop-entry">
                <button aria-label={t("browser.previewLoop", { name: loop.name })} onClick={() => void playFilePreview(loop.path)}><Icon name={playingPreview === loop.path ? "stop" : "play"} /></button>
                <span title={loop.path}><strong>{loop.name}</strong><small>{loop.tags.join(" · ") || t("browser.audioLoop")}</small></span>
                <button aria-label={t("browser.addLoop", { name: loop.name })} onClick={() => void importFiles([loop.path], selectedTrack?.kind === "audio" ? selectedTrack.track_id : null, transport?.position_sample ?? 0)}><Icon name="plus" /></button>
              </article>
            ))}
          </div>
          <p className="tree-label">{t("browser.projectTracks")}</p>
          {filteredTracks.map((track, index) => (
            <button className="tree-item" key={track.track_id} onClick={() => {
              setSelectedTrackId(track.track_id);
              setSelectedClipIds(new Set());
              setLastSelectedClipId(null);
              revealContextPanel("inspector");
            }}>
              <i style={{ background: `hsl(${184 + index * 38} 54% 56%)` }} />
              <span><strong>{track.name}</strong><small>{track.kind} · {t("browser.clipsCount", { count: track.clips.length })}</small></span>
              <b>{track.effects.length}</b>
            </button>
          ))}
          <p className="tree-label">{t("browser.quickAccess")}</p>
          <button className="tree-item" onClick={() => setBrowserQuery("")}>
            <i style={{ background: "transparent" }} />
            <span>
              <strong title={t("browser.recentMedia")}>{t("browser.recentMedia")}</strong>
              <small>{t("browser.recentMediaDetail")}</small>
            </span>
          </button>
          <button className="tree-item" disabled title="Coming soon">
            <i style={{ background: "transparent" }} />
            <span>
              <strong title={t("browser.favorites")}>{t("browser.favorites")}</strong>
              <small>{t("browser.favoritesDetail")}</small>
            </span>
          </button>
          
          <p className="tree-label">{t("browser.previewTitle")}</p>
          <div className="preview-list" style={{ padding: "0 8px 8px 8px" }}>
            <div style={{ display: "flex", gap: "4px", marginBottom: "8px" }}>
              <button 
                className="button-sm" 
                onClick={async () => {
                  try {
                    const selected = await invoke<string | null>("pick_audio_file");
                    if (selected) {
                      addRecentFile(selected);
                      setSelectedPreviewFile(selected);
                    }
                  } catch (e) {
                    console.error("Failed to pick file:", e);
                  }
                }}
                style={{ flex: 1, padding: "4px 8px", fontSize: "12px", cursor: "pointer", background: "var(--surface-2)", border: "1px solid var(--line)", borderRadius: "4px", color: "var(--text-primary)" }}
              >
                <Icon name="plus" /> {t("browser.previewAdd")}
              </button>
              {recentFiles.length > 0 && (
                <button 
                  className="button-sm" 
                  onClick={clearRecentFiles}
                  style={{ padding: "4px 8px", fontSize: "12px", cursor: "pointer", background: "transparent", border: "none", color: "var(--text-secondary)" }}
                >
                  {t("browser.previewClear")}
                </button>
              )}
            </div>
            
            {filteredRecentFiles.length === 0 ? (
              <p style={{ fontSize: "11px", color: "var(--text-secondary)", margin: "8px 0" }}>{t("browser.previewNoFiles")}</p>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: "4px", maxHeight: "150px", overflowY: "auto" }}>
                {filteredRecentFiles.map((file) => {
                  const parts = file.split(/[/\\]/);
                  const name = parts[parts.length - 1];
                  const isSelected = selectedPreviewFile === file;
                  const isPlaying = playingPreview === file;
                  return (
                    <div 
                      key={file} 
                      onClick={() => setSelectedPreviewFile(file)}
                      style={{ 
                        display: "flex", 
                        alignItems: "center", 
                        justifyContent: "space-between", 
                        padding: "6px 8px", 
                        borderRadius: "4px",
                        background: isSelected ? "var(--accent-soft)" : "transparent",
                        cursor: "pointer",
                        fontSize: "12px"
                      }}
                    >
                      <span title={file} style={{ 
                        whiteSpace: "nowrap", 
                        overflow: "hidden", 
                        textOverflow: "ellipsis", 
                        marginRight: "8px",
                        fontWeight: isSelected ? "bold" : "normal",
                        flex: 1
                      }}>
                        {name}
                      </span>
                      <div style={{ display: "flex", gap: "4px", flexShrink: 0, alignItems: "center" }}>
                        {isPlaying ? (
                          <button 
                            aria-label={t("browser.previewStop")} onClick={(e) => { e.stopPropagation(); stopPreview(); }}
                            style={{ background: "var(--danger-soft)", border: "none", color: "var(--text-primary)", padding: "2px 6px", borderRadius: "3px", cursor: "pointer", fontSize: "10px" }}
                          >
                            <Icon name="stop" />
                          </button>
                        ) : (
                          <button 
                            aria-label={t("browser.previewPlay")} onClick={(e) => { e.stopPropagation(); setSelectedPreviewFile(file); void playFilePreview(file); }}
                            style={{ background: "var(--surface-2)", border: "none", color: "var(--text-primary)", padding: "2px 6px", borderRadius: "3px", cursor: "pointer", fontSize: "10px" }}
                          >
                            <Icon name="play" />
                          </button>
                        )}
                        <button 
                          onClick={(e) => {
                            e.stopPropagation();
                            if (isSelected) setSelectedPreviewFile(null);
                            if (isPlaying) stopPreview();
                            setRecentFiles(prev => {
                              const next = prev.filter(p => p !== file);
                              localStorage.setItem("float-daw-recent-previews", JSON.stringify(next));
                              return next;
                            });
                          }} 
                          aria-label={t("browser.previewRemove", { name })}
                          style={{ background: "transparent", border: "none", color: "var(--text-secondary)", padding: "2px 4px", cursor: "pointer", fontSize: "10px" }}
                        >
                          <Icon name="close" />
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
            
            {selectedPreviewFile && (
              <div style={{ 
                marginTop: "12px", 
                padding: "8px", 
                borderRadius: "4px", 
                background: "var(--surface-2)",
                display: "flex",
                flexDirection: "column",
                gap: "6px"
              }}>
                <button 
                  disabled={ui.busy || !!importActivity}
                  onClick={() => {
                    const target = selectedTrack?.kind === "audio" ? selectedTrack.track_id : null;
                    void importFiles([selectedPreviewFile], target, transport?.position_sample ?? 0);
                  }}
                  style={{ width: "100%", padding: "6px 8px", fontSize: "11px", cursor: "pointer", background: "var(--warning-soft)", border: "none", color: "var(--text-primary)", fontWeight: "bold", borderRadius: "3px" }}
                >
                  Import to Track
                </button>
              </div>
            )}
          </div>
        </div>
        <button className="import-drop" disabled={ui.busy || !!importActivity} onClick={() => void chooseAndImportAudio()}>
          <Icon name="plus" /><strong>{t("browser.importAudio")}</strong><small>{t("browser.importAudioDetail")}</small>
        </button>
      </aside>

      <div
        role="separator"
        aria-orientation="vertical"
        aria-valuemin={150}
        aria-valuemax={400}
        aria-valuenow={browserWidth}
        className="resizer-left"
        style={{ display: showLeftResizer ? "block" : "none" }}
        onPointerDown={handleLeftPointerDown}
        tabIndex={0}
        onKeyDown={handleLeftKeyDown}
      />

      <section className="editor-pane">
        <div className="workspace-toolbar">
        <header className="topbar">
          <div>
            <div className="brand-row"><h1>Float</h1><span role="status" className={`project-state${ui.project.has_unsaved_changes ? " project-state-unsaved" : ""}`}>{isSaving ? t("app.saving") : ui.project.has_unsaved_changes ? t("topbar.unsaved") : t("topbar.saved")}</span></div>
          </div>
          <div className="topbar-actions">
            <button className="library-toggle" aria-expanded={browserOpen} onClick={() => { setBrowserOpen(!browserOpen); setContextOpen(false); }}><Icon name="plus" /> {t("browser.title")}</button>
            <button className="assist-toggle" aria-expanded={contextOpen && contextTab === "partner"} onClick={() => contextOpen && contextTab === "partner" ? closeContext() : revealContextPanel("partner")}><Icon name="partner" /> {t("song.assist")}</button>
            <button className="details-toggle" aria-label={t("song.details")} aria-expanded={contextOpen && contextTab === "inspector"} onClick={() => contextOpen && contextTab === "inspector" ? closeContext() : revealContextPanel("inspector")}><Icon name="mix" /></button>
            <button
              disabled={ui.busy || !!importActivity}
              onClick={() => void chooseAndImportAudio()}
            >
              {t("app.import")}
            </button>
            <button
              disabled={ui.busy}
              onClick={() => void saveProject()}
              className="save-project-button" aria-busy={isSaving}
            >
              {t("app.save")}
            </button>
            <button
              disabled={ui.busy || isSaving}
              onClick={() => setShowSaveTemplate(true)}
              className="save-template-button"
              title={t("app.saveAsTemplate")}
            >
              {t("app.saveAsTemplate")}
            </button>
            <button
              className="settings-button"
              disabled={ui.busy}
              onClick={() => void openSettings()}
              title={t("app.settings")}
              aria-label={t("app.settings")}
            >
              <Icon name="settings" />
            </button>
          </div>
        </header>

        <MediaIssuesBanner
          issues={ui.project.media_issues ?? []}
          busy={ui.busy}
          onRelink={(mediaId) =>
            void run(() => invoke("relink_missing_media", { mediaId }))
          }
          onContinueWithProxy={(mediaId) =>
            void run(() =>
              invoke("resolve_missing_media", {
                mediaId,
                action: { action: "continue_with_proxy" },
              }),
            )
          }
        />

        <nav className="transport">
          <div className="transport-group transport-main">
            <button
              className={`transport-play${transport?.playing ? " active" : ""}`}
              aria-pressed={transport?.playing ?? false} title={t("transport.play")}
              onClick={() =>
                void controlTransport("play")
              }
            >
              <Icon name="play" /><span className="sr-only">{t("transport.play")}</span>
            </button>
            <button
              className="transport-stop"
              title={t("transport.stop")}
              onClick={() =>
                void controlTransport("stop")
              }
            >
              <Icon name="stop" /><span className="sr-only">{t("transport.stop")}</span>
            </button>
            <button className={`transport-record recording${ui.project.recording.recording ? " active" : ""}`} disabled={!ui.project.recording.armed_track || ui.busy} onClick={() => void toggleRecording()} aria-pressed={ui.project.recording.recording} title={t("transport.record")}><Icon name="record" /><span className="sr-only">{t("transport.record")}</span></button>
          </div>
          <div className="transport-group transport-position">
            <strong>{Math.floor((transport?.position_sample ?? 0) / ui.project.sample_rate / 60)}:{String(Math.floor((transport?.position_sample ?? 0) / ui.project.sample_rate) % 60).padStart(2, "0")}</strong>
            <span title={t("transport.musicalPosition")}>
              {transport?.musical.bar ?? 1}.{transport?.musical.beat ?? 1}.{formatMusicalTick(transport?.musical.tick ?? 0)}
            </span>
          </div>
          <details className="transport-options"><summary aria-label={t("song.tools")}><Icon name="metronome" /></summary><div className="transport-options-popover">
            <button
              className={transport?.loop_enabled ? "active" : ""}
              onClick={() => void toggleLoop()}
              aria-pressed={transport?.loop_enabled ?? false} title={t("transport.loop")}
            >
              <Icon name="loop" /><span className="sr-only">{t("transport.loop")}</span>
            </button>
            <button
              className={transport?.metronome_enabled ? "active" : ""}
              onClick={() => void toggleMetronome()}
              aria-pressed={transport?.metronome_enabled ?? false} title={t("transport.metronome")}
            >
              <Icon name="metronome" /><span className="sr-only">{t("transport.metronome")}</span>
            </button>
            <EffectParamSlider name={t("transport.metronomeVolume")} paramId="metronome" minimum={0} maximum={1} step={0.01}
              value={transport?.metronome_volume ?? 1} defaultValue={1} onCommit={(_id, value) => updateMetronomeVolume(value)} />
          <label className="count-in-control">{t("transport.countIn")} <select value={ui.project.recording.count_in_bars} disabled={ui.project.recording.recording} onChange={event => void invoke("arm_recording", { track: ui.project?.recording.armed_track ?? null, inputSource: ui.project?.recording.input_source ?? null, countInBars: Number(event.target.value) }).then(refresh)}><option value={0}>{t("transport.countInOff")}</option><option value={1}>{t("transport.countInOneBar")}</option><option value={2}>{t("transport.countInTwoBars")}</option></select></label>

          </div></details>
          <label className="tempo-control">
            <input
              key={`tempo-${ui.project.tempo_bpm}`}
              type="number"
              min="20"
              max="400"
              step="0.1"
              aria-label={t("transport.tempo")}
              defaultValue={ui.project.tempo_bpm}
              disabled={ui.busy}
              onKeyDown={(event) => {
                if (event.key !== "Enter") {
                  return;
                }
                const bpm = Number((event.target as HTMLInputElement).value);
                if (Number.isFinite(bpm) && bpm > 0 && bpm !== ui.project?.tempo_bpm) {
                  void applyBatch({
                    label: `Set tempo ${bpm} BPM`,
                    commands: [{ kind: "set_tempo", payload: { bpm, at: null } }],
                  });
                }
              }}
            />
            {t("transport.tempo")}
          </label>
          <span className="spacer" />
          <div className="transport-group transport-actions">
            <button
              onClick={() => setShowExportDialog(true)}
              title={t("export.title")}
            >
              {t("transport.exportWav")}
            </button>
            <button
              className="transport-icon-button"
              disabled={!ui.project.can_undo || ui.busy}
              title={t("transport.undo")}
              onClick={() => void run(() => invoke("undo"))}
            >
              <Icon name="undo" /><span className="sr-only">{t("transport.undo")}</span>
            </button>
            <button
              className="transport-icon-button"
              disabled={!ui.project.can_redo || ui.busy}
              title={t("transport.redo")}
              onClick={() => void run(() => invoke("redo"))}
            >
              <Icon name="redo" /><span className="sr-only">{t("transport.redo")}</span>
            </button>
          </div>
        </nav>
        </div>

        <details className="tempo-map-editor">
          <summary>
            {ui.project.tempo_changes.length === 1
              ? t("tempomap.summary", { count: ui.project.tempo_changes.length })
              : t("tempomap.summaryPlural", { count: ui.project.tempo_changes.length })}
          </summary>
          <button
            disabled={ui.busy}
            onClick={() => {
              const beatText = window.prompt(t("tempomap.promptBeat"), "4");
              const bpmText = window.prompt(t("tempomap.promptTempo"), String(ui.project?.tempo_bpm ?? 120));
              if (beatText === null || bpmText === null) return;
              const beat = Number(beatText);
              const bpm = Number(bpmText);
              if (!Number.isFinite(beat) || beat <= 0 || !Number.isFinite(bpm) || bpm <= 0) return;
              void applyBatch({
                label: `Add tempo ${bpm} BPM`,
                commands: [{ kind: "add_tempo_change", payload: {
                  id: crypto.randomUUID(), position: Math.round(beat * 960_000), bpm,
                } }],
              });
            }}
          >{t("tempomap.addChange")}</button>
          {ui.project.tempo_changes.map((change, index) => (
            <span className="tempo-map-entry" key={change.id}>
              <button
                disabled={ui.busy}
                title="Edit BPM"
                onClick={() => {
                  const value = window.prompt(t("tempomap.promptTempo"), String(change.bpm));
                  if (value === null) return;
                  const bpm = Number(value);
                  if (Number.isFinite(bpm) && bpm > 0) void applyBatch({
                    label: `Set tempo ${bpm} BPM`,
                    commands: [{ kind: "set_tempo_change_bpm", payload: { id: change.id, bpm } }],
                  });
                }}
              >{t("tempomap.editBpm", { beat: (change.start_beat / 960_000).toFixed(2), bpm: change.bpm.toFixed(1) })}</button>
              {index > 0 && <button disabled={ui.busy} onClick={() => {
                const value = window.prompt(t("tempomap.promptNewBeat"), String(change.start_beat / 960_000));
                if (value === null) return;
                const beat = Number(value);
                if (Number.isFinite(beat) && beat > 0) void applyBatch({
                  label: "Move tempo change",
                  commands: [{ kind: "move_tempo_change", payload: {
                    id: change.id, position: Math.round(beat * 960_000),
                  } }],
                });
              }}>{t("tempomap.move")}</button>}
              {index > 0 && <button disabled={ui.busy} onClick={() => void applyBatch({
                label: "Delete tempo change",
                commands: [{ kind: "delete_tempo_change", payload: { id: change.id } }],
              })}>{t("tempomap.delete")}</button>}
            </span>
          ))}
        </details>

        <SongOverview project={ui.project} selectedId={visibleSectionId} onSelect={selectSection} />

        <section className="timeline-section">
          <SectionNavigator project={ui.project} selectedId={visibleSectionId} onSelect={selectSection} busy={ui.busy}
            onAdd={name => applyBatch({ label: `Add section ${name}`, commands: [{ kind: "add_marker", payload: { marker_id: crypto.randomUUID(), name, position: { type: "absolute", start: transport?.position_sample ?? 0 } } }] })} />
          <div className="section-heading">
            <div>
              <h2>{t("arrangement.title")}</h2>
              <span>
                rev {ui.project.revision} · {ui.project.sample_rate.toLocaleString()} Hz
              </span>
            </div>
            <span>{t("arrangement.selected", { count: selectedClipIds.size })}</span>
          </div>
          <div className="timeline-viewport" style={{ position: "relative" }}>
              {tracks.length === 0 && (
                <EmptyTimelinePrompt
                  busy={ui.busy}
                  onImportFile={() => void chooseAndImportAudio()}
                  onRecord={() => void startRecordingFromEmpty()}
                  onAskAI={() => revealContextPanel("partner")}
                />
              )}
            <div className="arrangement-grid" style={{ position: "relative" }}>
              <div className="track-headers">
                <div className="track-header-ruler">{t("arrangement.tracksHeader")}</div>
                {tracks.map((track, index) => <TrackHeader key={track.track_id} track={track} index={index} selected={selectedTrackId === track.track_id} gain={pendingMix[track.track_id]?.gain ?? track.gain_db} pan={pendingMix[track.track_id]?.pan ?? track.pan}
                  isLast={index === tracks.length - 1}
                  armed={ui.project?.recording.armed_track === track.track_id}
                  inputSource={ui.project?.recording.armed_track === track.track_id ? ui.project.recording.input_source : null}
                  inputDevices={inputDevices}
                  onArm={() => void armTrack(track)}
                  onInputSource={source => void armTrack(track, source)}
                  onSelect={() => {
                    setSelectedTrackId(track.track_id);
                    setSelectedClipIds(new Set());
                    setLastSelectedClipId(null);
                  }}
                  onMixChange={(type, value) => previewMix(track, type, value)}
                  onCommit={(type, value) => commitMix(track, type, value)}
                  onCancel={type => cancelMix(track, type)}
                  onToggle={type => void applyBatch(makeSetTrackCommand(track.track_id, { type, value: !track[type] } as TrackParamValue, track.name))}
                  onRename={name => renameTrack(track, name)}
                  onDelete={() => {
                    if (window.confirm(t("confirm.deleteTrack", { name: track.name }))) {
                      void run(() => invoke("confirm_destructive", { batch: { label: `Delete ${track.name}`, commands: [{ kind: "delete_track", payload: { track: track.track_id } }] }, source: "ui", actionId: "command.delete_track", baseRevision: ui.project?.revision }));
                    }
                  }}
                  onReorder={toIndex => void applyBatch({ label: `Reorder ${track.name}`, commands: [{ kind: "reorder_track", payload: { track: track.track_id, to_index: toIndex } }] })}
                  customColor={trackColors[track.track_id]}
                  onColorChange={color => handleTrackColorChange(track.track_id, color)}
                  expanded={expandedTrackIds.has(track.track_id)}
                  onToggleExpand={() => {
                    setExpandedTrackIds((prev) => {
                      const next = new Set(prev);
                      if (next.has(track.track_id)) next.delete(track.track_id);
                      else next.add(track.track_id);
                      return next;
                    });
                  }}
                  parameterMetadata={parameterMetadata}
                  onAddAutomationLane={(instanceId, paramId, defaultValue) => {
                    void applyBatch({
                      label: "Add automation lane",
                      commands: [
                        {
                          kind: "add_automation_point",
                          payload: {
                            target: `${instanceId}:${paramId}`,
                            at: { type: "musical", start: 0 },
                            value: defaultValue,
                          },
                        },
                      ],
                    });
                  }}
                  onClearAutomation={(instanceId, paramId) => {
                    void applyBatch({
                      label: "Clear automation",
                      commands: [
                        {
                          kind: "clear_automation",
                          payload: {
                            target: `${instanceId}:${paramId}`,
                            range: null,
                          },
                        },
                      ],
                    });
                  }}
                />)}
                <div className="add-track-row"><button data-testid="add-audio-track" onClick={() => void addAudioTrack()}>{t("arrangement.addAudioTrack")}</button>
                <button onClick={() => void addMidiTrack()}>{t("arrangement.addMidiTrack")}</button>
                {selectedTrack?.kind === "midi" && <button className="primary-action" onClick={() => void createMidiClip(selectedTrack.track_id, transport?.position_sample ?? 0)}>{t("arrangement.createMidiClip")}</button>}</div>
              </div>
              <Timeline
              ref={timelineRef}
              tracks={tracks}
              markers={ui.project.markers || []}
              sampleRate={ui.project.sample_rate}
              tempoBpm={ui.project.tempo_bpm}
              tempoChanges={ui.project.tempo_changes}
              meterSegments={ui.project.meter_segments}
              revision={ui.project.revision}
              expandedTrackIds={expandedTrackIds}
              parameterMetadata={parameterMetadata}
              onDroppedFiles={handleDroppedFiles}
              onCreateMidiClip={(trackId, sample) => void createMidiClip(trackId, sample)}
              playheadSample={transport?.position_sample ?? 0}
              playing={transport?.playing ?? false}
              selectedClipIds={selectedClipIds}
              lastSelectedClipId={lastSelectedClipId}
              snapMode={snapMode}
              onSnapModeChange={setSnapMode}
              onSelectionChange={(ids, lastId) => {
                setSelectedClipIds(ids);
                setLastSelectedClipId(lastId);
                const owner = tracks.find((track) => track.clips.some((clip) => clip.clip_id === lastId));
                if (owner) setSelectedTrackId(owner.track_id);
              }}
              onApplyBatch={(batch) => {
                // Delete clip goes through confirm_destructive; others through apply_batch
                const hasDelete = batch.commands.some((c) => c.kind === "delete_clip");
                if (hasDelete) {
                  if (window.confirm(t("confirm.deleteClip"))) {
                    const source = pendingTimelineSource.current;
                    pendingTimelineSource.current = "ui";
                    void run(() => invoke("confirm_destructive", { batch, source, actionId: "command.delete_clip", baseRevision: ui.project?.revision }));
                  } else {
                    pendingTimelineSource.current = "ui";
                  }
                } else {
                  const source = pendingTimelineSource.current;
                  pendingTimelineSource.current = "ui";
                  void applyBatch(batch, source, undefined, ui.project?.revision);
                }
              }}
              onApplyInternalBatch={(batch) => {
                // Overlap cleanup is part of the user's move/paste transaction, not an
                // independently requested deletion. The facade still validates and audits it.
                void run(() => invoke("apply_internal_arrangement_batch", { batch }));
              }}
              onConsolidate={(clipIds) => void run(() => invoke("consolidate_clips", { clipIds }))}
              loopEnabled={transport?.loop_enabled ?? false}
              loopStart={transport?.loop_start ?? 0}
              loopEnd={transport?.loop_end ?? 0}
              />
            </div>
          </div>
        </section>

        <div
          role="separator"
          aria-orientation="horizontal"
          aria-valuemin={200}
          aria-valuemax={Math.max(200, windowHeight - 300)}
          aria-valuenow={bottomHeight}
          aria-label="Mixer and Editor panel height resizer"
          className="resizer-bottom"
          hidden={!detailVisible}
          onPointerDown={handleBottomPointerDown}
          onPointerUp={handleBottomPointerUpOrCancel}
          onPointerCancel={handleBottomPointerUpOrCancel}
          tabIndex={0}
          onKeyDown={handleBottomKeyDown}
        />

        <section className={`bottom-dock${detailVisible ? "" : " detail-empty"}`} style={{ flex: `0 1 ${detailVisible ? bottomHeight : 64}px`, height: `${detailVisible ? bottomHeight : 64}px` }}>
          {selectedClip && <div className="selection-toolbar"><div><Icon name={selectedClip.clip.content.type === "audio" ? "audio" : "instrument"} /><strong>{selectedClip.track.name}</strong><small>{selectedClip.clip.content.type === "audio" ? t("clip.title") : t("tabs.piano")}</small></div>
            <button disabled={ui.busy} onClick={() => timelineRef.current?.split()}>{t("timeline.menuSplit")}</button>
            <button disabled={ui.busy} onClick={() => timelineRef.current?.duplicate()}>{t("timeline.menuDuplicate")}</button>
          </div>}
          <nav className="deck-tabs" role="tablist" aria-label="Editor detail panels">
            {(["mixer", "device", "piano", "clip"] as const).map(tab => <button role="tab" aria-selected={bottomTab === tab} key={tab} className={bottomTab === tab ? "active" : ""} onClick={() => setBottomTab(tab)}>{{ mixer: t("tabs.mixer"), device: t("tabs.device"), piano: t("tabs.piano"), clip: t("tabs.clip") }[tab]}</button>)}
          </nav>
          {bottomTab === "mixer" && <div className="mixer-strips">
            {[...tracks].sort((a,b) => Number(a.kind === "master" || a.kind === "bus") - Number(b.kind === "master" || b.kind === "bus")).map((track, index) => <article key={track.track_id} className={`channel-strip${track.kind === "master" ? " master-strip" : ""}${selectedTrackId === track.track_id ? " selected" : ""}`} style={{ borderTopColor: trackColor(index) }} onClick={() => {
              setSelectedTrackId(track.track_id);
              setSelectedClipIds(new Set());
              setLastSelectedClipId(null);
            }}>
              <strong onDoubleClick={() => { const name = window.prompt(t("track.promptName"), track.name)?.trim(); if (name) renameTrack(track, name); }}>{track.name}</strong><small>{track.kind}</small>
              <Knob value={pendingMix[track.track_id]?.pan ?? track.pan} min={-1} max={1} defaultValue={0} centerSnap label={t("track.panLabel")} format={formatPan} onChange={pan => previewMix(track, "pan", pan)} onCommit={value => commitMix(track, "pan", value)} onCancel={() => cancelMix(track, "pan")} />
              <div className="channel-fader">
                <Fader value={pendingMix[track.track_id]?.gain ?? track.gain_db} onChange={gain => previewMix(track, "volume", gain)} onCommit={() => commitMix(track, "volume")} onCancel={() => cancelMix(track, "volume")} />
                <PeakMeter trackId={track.track_id} />
                {track.kind === "master" && (
                  <div className="master-extra-meters">
                    <MasterMeter />
                    <SpectrumAnalyzer />
                  </div>
                )}
              </div>
              <div className="channel-buttons"><button className={track.mute ? "active" : ""} onClick={() => void applyBatch(makeSetTrackCommand(track.track_id, { type: "mute", value: !track.mute }, track.name))}>M</button><button className={track.solo ? "active" : ""} onClick={() => void applyBatch(makeSetTrackCommand(track.track_id, { type: "solo", value: !track.solo }, track.name))}>S</button></div>
              {track.kind !== "master" && (
                <div className="mixer-sends">
                  <span className="sends-title">{t("track.sends")}</span>
                  <div className="sends-list">
                    {(ui.project?.sends || []).filter(s => s.source === track.track_id).map(send => {
                      const destTrack = tracks.find(t => t.track_id === send.destination);
                      const key = `${send.source}:${send.destination}`;
                      const gainValue = sendsDraft[key] ?? send.gain;
                      return (
                        <div key={send.destination} className="mixer-send-item">
                          <span className="send-dest-name">{destTrack?.name ?? send.destination}</span>
                          <div className="send-controls">
                            <Knob
                              value={gainValue}
                              min={-60}
                              max={6}
                              defaultValue={0}
                              label="Gain"
                              onChange={gain => previewSendGain(track.track_id, send.destination, gain)}
                              onCommit={value => commitSendGain(track.track_id, send.destination, value, send.enabled, send.pre_fader)}
                              onCancel={() => cancelSendGain(track.track_id, send.destination)}
                            />
                            <button
                              className={`send-pre-toggle ${send.pre_fader ? "active" : ""}`}
                              onClick={(e) => {
                                e.stopPropagation();
                                void applyBatch({
                                  label: "Toggle send pre-fader",
                                  commands: [{
                                    kind: "upsert_send",
                                    payload: {
                                      source: track.track_id,
                                      destination: send.destination,
                                      gain: send.gain,
                                      enabled: send.enabled,
                                      pre_fader: !send.pre_fader
                                    }
                                  }]
                                });
                              }}
                              title={t("track.prePost")}
                            >
                              {send.pre_fader ? "PRE" : "POST"}
                            </button>
                            <button
                              className={`send-enable-toggle ${send.enabled ? "active" : ""}`}
                              onClick={(e) => {
                                e.stopPropagation();
                                void applyBatch({
                                  label: "Toggle send enable",
                                  commands: [{
                                    kind: "upsert_send",
                                    payload: {
                                      source: track.track_id,
                                      destination: send.destination,
                                      gain: send.gain,
                                      enabled: !send.enabled,
                                      pre_fader: send.pre_fader
                                    }
                                  }]
                                });
                              }}
                            >
                              {send.enabled ? "On" : "Off"}
                            </button>
                            <button
                              className="send-remove-btn" aria-label={t("track.removeSend")}
                              onClick={(e) => {
                                e.stopPropagation();
                                void applyBatch({
                                  label: "Remove send",
                                  commands: [{
                                    kind: "remove_send",
                                    payload: {
                                      source: track.track_id,
                                      destination: send.destination
                                    }
                                  }]
                                });
                              }}
                              title={t("track.removeSend")}
                            >
                              <Icon name="close" />
                            </button>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                  <div className="add-send-wrapper">
                    <select
                      className="add-send-select"
                      onClick={e => e.stopPropagation()}
                      onChange={e => {
                        e.stopPropagation();
                        const dest = e.target.value;
                        if (dest) {
                          void applyBatch({
                            label: "Add send",
                            commands: [{
                              kind: "upsert_send",
                              payload: {
                                source: track.track_id,
                                destination: dest,
                                gain: 0,
                                enabled: true,
                                pre_fader: false
                              }
                            }]
                          });
                          e.target.value = "";
                        }
                      }}
                    >
                      <option value="">{t("track.addSend")}</option>
                      {tracks
                        .filter(t => t.kind === "bus" && t.track_id !== track.track_id)
                        .map(t => (
                          <option key={t.track_id} value={t.track_id}>
                            {t.name}
                          </option>
                        ))}
                    </select>
                  </div>
                </div>
              )}
            </article>)}
          </div>}
          {bottomTab === "device" && (!selectedTrack ? <div className="dock-empty">{t("track.selectTrackPrompt")}</div> : (
            <div className="device-dock-container">
              <div className="real-device-chain">
                <div className="effect-add">
                  <button onClick={() => setEffectBrowserOpen(open => !open)}>{t("device.addEffect")}</button>
                  {effectBrowserOpen && <div className="effect-browser" role="dialog" aria-label={t("device.effectBrowser")}>{BUILTIN_EFFECT_CATALOG.map(item => <button key={item.id} onClick={() => { void applyBatch(makeInsertBuiltinEffectCommand(selectedTrack.track_id, item.id, crypto.randomUUID(), selectedTrack.effects.length)); setEffectBrowserOpen(false); }}><strong>{t(`effect.${item.key}.name`)}</strong><small>{t(`effect.${item.key}.description`)}</small></button>)}</div>}
                </div>
                {selectedTrack.effects.length === 0 ? <div className="dock-empty">{t("track.noEffects", { name: selectedTrack.name })}</div> : selectedTrack.effects.map((effect, index) => {
                  const health = selectedTrack.plugin_health.find(item => item.instance_id === effect.id);
                  const move = (offset: number) => {
                    const reordered = [...selectedTrack.effects];
                    const [item] = reordered.splice(index, 1);
                    reordered.splice(index + offset, 0, item);
                    void applyBatch(makeReplaceEffectChainCommand(selectedTrack, reordered, `Move ${effect.plugin_id.id}`));
                  };
                  
                  const isDynamics = ["float.comp", "float.limiter", "float.gate"].includes(effect.plugin_id.id);

                  return (
                    <article className="rack-device" key={effect.id}>
                      <strong>
                        {effect.plugin_id.id === "float.synth"
                          ? t("synth.title")
                          : (BUILTIN_EFFECT_CATALOG.find(item => item.id === effect.plugin_id.id)
                            ? t(`effect.${BUILTIN_EFFECT_CATALOG.find(item => item.id === effect.plugin_id.id)!.key}.name`)
                            : effect.plugin_id.id)}
                      </strong>
                      <div className="device-actions">
                        <button
                          type="button"
                          className="btn-open-plugin-editor"
                          onClick={() => void handleOpenPluginEditor(effect.id)}
                          aria-label={t("pluginEditor.openInWindow")}
                          title={t("pluginEditor.openInWindow")}
                        >
                          {t("pluginEditor.openInWindow")}
                        </button>
                        <button disabled={index === 0} onClick={() => move(-1)} aria-label={t("device.moveUp")}><Icon name="arrowUp" /></button>
                        <button disabled={index === selectedTrack.effects.length - 1} onClick={() => move(1)} aria-label={t("device.moveDown")}><Icon name="arrowDown" /></button>
                        <button onClick={() => void applyBatch(makeReplaceEffectChainCommand(selectedTrack, selectedTrack.effects.filter(candidate => candidate.id !== effect.id), `Remove ${effect.plugin_id.id}`))}>{t("device.remove")}</button>
                      </div>
                      <PluginHealthIndicator healthEntry={health} />
                      <button className={effect.enabled ? "active" : ""} onClick={() => void applyBatch({ label: `${effect.enabled ? "Bypass" : "Enable"} ${effect.plugin_id.id}`, commands: [{ kind: "set_effect_enabled", payload: { instance: effect.id, enabled: !effect.enabled } }] })}>{effect.enabled ? t("device.enabled") : t("device.bypassed")}</button>
                      {canRetryPlugin(health?.status ?? "available") && <button onClick={() => void run(() => invoke("reinstantiate_plugins"))}>{t("device.retry")}</button>}
                      
                      {isDynamics && (
                        <GainReductionMeter instanceId={effect.id} />
                      )}

                      {effect.plugin_id.id === "float.synth" ? (
                        <SynthDevice effect={effect} onApplyBatch={batch => applyBatch(batch)} />
                      ) : (
                        <div className="effect-param-grid">
                          {metadataForEffect(effect, parameterMetadata).map(({ paramId, metadata, value }) => (
                            <EffectParamSlider
                              key={paramId}
                              name={metadata.name}
                              paramId={paramId}
                              minimum={metadata.minimum}
                              maximum={metadata.maximum}
                              step="0.01"
                              value={value}
                              onCommit={(id, val) => commitEffectParam(effect, id, val)}
                            />
                          ))}
                        </div>
                      )}
                    </article>
                  );
                })}
              </div>
              {selectedTrack.kind !== "master" && (
                <div className="device-sends-panel">
                  <h3>{t("track.sends")}</h3>
                  <div className="device-sends-list">
                    {(ui.project?.sends || []).filter(s => s.source === selectedTrack.track_id).map(send => {
                      const destTrack = tracks.find(t => t.track_id === send.destination);
                      const key = `${send.source}:${send.destination}`;
                      const gainValue = sendsDraft[key] ?? send.gain;
                      return (
                        <div key={send.destination} className="device-send-item">
                          <span className="send-dest-name">{destTrack?.name ?? send.destination}</span>
                          <div className="send-controls">
                            <Knob
                              value={gainValue}
                              min={-60}
                              max={6}
                              defaultValue={0}
                              label="Gain"
                              onChange={gain => previewSendGain(selectedTrack.track_id, send.destination, gain)}
                              onCommit={value => commitSendGain(selectedTrack.track_id, send.destination, value, send.enabled, send.pre_fader)}
                              onCancel={() => cancelSendGain(selectedTrack.track_id, send.destination)}
                            />
                            <button
                              className={`send-pre-toggle ${send.pre_fader ? "active" : ""}`}
                              onClick={() => void applyBatch({
                                label: "Toggle send pre-fader",
                                commands: [{
                                  kind: "upsert_send",
                                  payload: {
                                    source: selectedTrack.track_id,
                                    destination: send.destination,
                                    gain: send.gain,
                                    enabled: send.enabled,
                                    pre_fader: !send.pre_fader
                                  }
                                }]
                              })}
                            >
                              {send.pre_fader ? "PRE" : "POST"}
                            </button>
                            <button
                              className={`send-enable-toggle ${send.enabled ? "active" : ""}`}
                              onClick={() => void applyBatch({
                                label: "Toggle send enable",
                                commands: [{
                                  kind: "upsert_send",
                                  payload: {
                                    source: selectedTrack.track_id,
                                    destination: send.destination,
                                    gain: send.gain,
                                    enabled: !send.enabled,
                                    pre_fader: send.pre_fader
                                  }
                                }]
                              })}
                            >
                              {send.enabled ? "On" : "Off"}
                            </button>
                            <button
                              className="send-remove-btn"
                              onClick={() => void applyBatch({
                                label: "Remove send",
                                commands: [{
                                  kind: "remove_send",
                                  payload: {
                                    source: selectedTrack.track_id,
                                    destination: send.destination
                                  }
                                }]
                              })}
                            >
                              <Icon name="close" />
                            </button>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                  <div className="device-add-send-wrapper">
                    <select
                      className="add-send-select"
                      onChange={e => {
                        const dest = e.target.value;
                        if (dest) {
                          void applyBatch({
                            label: "Add send",
                            commands: [{
                              kind: "upsert_send",
                              payload: {
                                source: selectedTrack.track_id,
                                destination: dest,
                                gain: 0,
                                enabled: true,
                                pre_fader: false
                              }
                            }]
                          });
                          e.target.value = "";
                        }
                      }}
                    >
                      <option value="">{t("track.addSend")}</option>
                      {tracks
                        .filter(t => t.kind === "bus" && t.track_id !== selectedTrack.track_id)
                        .map(t => (
                          <option key={t.track_id} value={t.track_id}>
                            {t.name}
                          </option>
                        ))}
                    </select>
                  </div>
                </div>
              )}
            </div>
          ))}
          {bottomTab === "piano" && (selectedClip?.clip.content.type === "midi" ? (
            <PianoRoll
              clip={selectedClip.clip}
              busy={ui.busy}
              onApplyBatch={batch => applyBatch(batch)}
              playheadSample={transport?.position_sample ?? 0}
              playing={transport?.playing ?? false}
              sampleRate={ui.project.sample_rate}
              tempoBpm={ui.project.tempo_bpm}
              tempoChanges={ui.project.tempo_changes || []}
              meterSegments={ui.project.meter_segments || []}
              snapMode={snapMode}
              onSnapModeChange={setSnapMode}
            />
          ) : (
            <div className="dock-empty">{t("dock.selectMidiClip")}</div>
          ))}
          {bottomTab === "clip" && selectedClip && <ClipPreview key={selectedClip.clip.clip_id} clip={selectedClip.clip} timebase={songMap(ui.project).timebase} />}
          {bottomTab === "clip" && (selectedClip ? <ClipInspector key={`${selectedClip.clip.clip_id}-${ui.project.revision}`} clip={selectedClip.clip} trackName={selectedClip.track.name} sampleRate={ui.project.sample_rate} busy={ui.busy} onApplyBatch={batch => applyBatch(batch)} /> : <div className="dock-empty">{t("clip.selectClipPrompt")}</div>)}
        </section>

      </section>

      <div
        role="separator"
        aria-orientation="vertical"
        aria-valuemin={200}
        aria-valuemax={600}
        aria-valuenow={contextWidth}
        className="resizer-right"
        style={{ display: showRightResizer ? "block" : "none" }}
        onPointerDown={handleRightPointerDown}
        tabIndex={0}
        onKeyDown={handleRightKeyDown}
      />

      <aside className="ai-pane" aria-label={t("inspector.askPartner")} hidden={!contextOpen}>
        <div className="context-header">
          <div><span className="eyebrow">CONTEXT</span><h2>{contextTab[0].toUpperCase() + contextTab.slice(1)}</h2></div>
          <button className="context-close" aria-label={t("song.close")} onClick={closeContext}><Icon name="close" /></button>
        </div>
        <nav className="context-tabs" role="tablist" aria-label="Context panels">
          {(["inspector", "partner", "history", "analysis"] as const).map((tab) => <button key={tab} role="tab" aria-selected={contextTab === tab} aria-controls={`context-panel-${tab}`} className={contextTab === tab ? "active" : ""} onClick={() => setContextTab(tab)}>{tab}</button>)}
        </nav>
        {contextTab === "analysis" && <section id="context-panel-analysis" role="tabpanel">
          <div className="semantic-panel">
            <div className="section-heading">
              <div>
                <h2>Semantic</h2>
                <span>{semanticSummary?.semantic_available ? "available" : "unavailable"}</span>
              </div>
            </div>
            <div className="semantic-row">
              <strong>Similar</strong>
              <span>{semanticSummary?.similarity.matches.length ?? 0} matches</span>
            </div>
            <div className="semantic-row">
              <strong>Proposal spacing</strong>
              <span>
                {semanticSummary?.diversification.proposals
                  .map((proposal) =>
                    proposal.nearest_distance === null
                      ? "n/a"
                      : proposal.nearest_distance.toFixed(3),
                  )
                  .join(" · ") || "n/a"}
              </span>
            </div>
          </div>
        </section>}

        {contextTab === "partner" && <section id="context-panel-partner" className="partner-panel" role="tabpanel">
          <div className="section-heading">
            <div>
              <h2>{t("partner.title")}</h2>
              <span>{appSettings?.ai?.provider ? `${appSettings.ai.provider} (${appSettings.ai.model || t("ai.noModel")})` : t("partner.notConfigured")}</span>
            </div>
            <button className="secondary" style={{ padding: "2px 8px", fontSize: "11px" }} onClick={() => setShowSettings(true)}>
              {t("partner.settings")}
            </button>
          </div>

          {!appSettings?.ai?.provider ? (
            <div className="ai-not-configured">
              <p>{t("partner.notConfigured")}</p>
              <button className="btn-confirm" onClick={() => setShowSettings(true)}>{t("partner.btnConfigure")}</button>
            </div>
          ) : (
            <>
              <div className="chat-messages-list" tabIndex={0}
                ref={(node) => {
                  chatViewportRef.current = node;
                  if (node) node.scrollTop = chatScrollRef.current.follow ? node.scrollHeight : chatScrollRef.current.top;
                }}
                onScroll={(event) => {
                  const node = event.currentTarget;
                  chatScrollRef.current = { top: node.scrollTop, follow: node.scrollHeight - node.clientHeight - node.scrollTop < 24 };
                }}
              >
              {chatMessages.length === 0 && !aiGenerating && !aiError ? (
                <div style={{ padding: "16px", textAlign: "center", color: "var(--text-secondary)", fontSize: "13px" }}>
                  {t("partner.noHistory")}
                </div>
              ) : (
                <>
                  {chatMessages.map((msg) => (
                    <div key={msg.id} className={`chat-message role-${msg.role}`}>
                      <div className="chat-message-meta">
                        <span>{msg.role === "user" ? t("partner.roleYou") : t("partner.rolePartner")}</span>
                        <span>{msg.provider} · {msg.scope}</span>
                      </div>
                      <div className="chat-message-text"><MarkdownMessage>{msg.content}</MarkdownMessage></div>
                      {msg.draftId && (
                        <div className="chat-message-draft">
                          <span>{t("partner.draftGenerated")}</span>
                          <code>{msg.draftId.slice(0, 8)}</code>
                        </div>
                      )}
                    </div>
                  ))}
                </>
              )}

              {aiGenerating && chatMessages.at(-1)?.role !== "model" && (
                <div className="ai-status-container" role="status">
                  <ProgressIndicator label={t("partner.generating")} />
                  <span className="ai-status-text">{t("partner.generating")}</span>
                  <button className="secondary" style={{ padding: "2px 8px", fontSize: "11px" }} onClick={cancelActiveAiRequest}>{t("partner.cancel")}</button>
                </div>
              )}

              {aiError && (
                <div className="ai-error-container" role="alert">
                  <span className="ai-error-text"><strong>{t("partner.errorPrefix")}</strong> {aiError}</span>
                  <button className="secondary" style={{ alignSelf: "flex-end", padding: "2px 8px", fontSize: "11px" }} onClick={() => void submitAiPrompt(lastPrompt, true)}>{t("partner.btnRetry")}</button>
                </div>
              )}

              </div>

              <form
                className="ai-chat-composer"
                aria-label={t("aiDock.label")}
                onSubmit={(event) => {
                  event.preventDefault();
                  void submitAiPrompt();
                }}
              >
                <div className="ai-chat-target">
                  <Icon name="target" />
                  <span><b>{t("aiDock.target")}</b>{aiTargetLabel}</span>
                </div>
                <label>
                  <span className="sr-only">{t("aiDock.label")}</span>
                  <textarea
                    value={aiPrompt}
                    disabled={aiGenerating}
                    rows={3}
                    onChange={(event) => setAiPrompt(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing && !aiGenerating) {
                        event.preventDefault();
                        void submitAiPrompt();
                      }
                    }}
                    placeholder={t("aiDock.placeholder")}
                  />
                </label>
                <button type="submit" disabled={ui.busy || aiGenerating || !aiPrompt.trim()}>{t("aiDock.plan")}</button>
                <span className="sr-only" role="status" aria-live="polite">{aiAnnouncement}</span>
              </form>
            </>
          )}

          <div className="section-heading" style={{ marginTop: "16px" }}>
            <div>
              <h2>{t("partner.proposalsTitle")}</h2>
              <span>{t("partner.pending", { count: pendingDrafts.length })}</span>
            </div>
          </div>
          <div className="proposal-list">
            {pendingDrafts.length === 0 ? (
              <p className="muted">{t("partner.empty")}</p>
            ) : (
              visiblePendingDrafts.map((draft) => (
                <article
                  className="proposal-card"
                  key={draft.draft_id}
                  data-proposal-branch={proposalBranchKey(draft)}
                >
                  <div className="proposal-meta">
                    <span>{t("partner.sourceAi")} · {draft.session_id.slice(0, 8)}</span>
                    {draft.destructive && <b>{t("partner.destructive")}</b>}
                  </div>
                  <h3>{draft.label}</h3>
                  <div className={`ai-execution-status status-${draft.execution_status}`} role="status">
                    <strong>{draft.execution_status.replaceAll("_", " ")}</strong>
                    <span>{t("aiDock.target")}: {draft.scope_summary}</span>
                    <small>Snapshot {draft.base_revision}</small>
                  </div>
                  {draft.plan.length > 0 && (
                    <fieldset className="ai-plan-editor">
                      <legend>{t("partner.planTitle")}</legend>
                      {draft.plan.map((step) => {
                        const selected = planSelections[draft.draft_id] ?? draft.plan.filter((item) => item.enabled).map((item) => item.command_index);
                        return (
                          <label key={`${draft.draft_id}-${step.command_index}`}>
                            <input
                              type="checkbox"
                              checked={selected.includes(step.command_index)}
                              onChange={(event) => setPlanSelections((current) => {
                                const existing = current[draft.draft_id] ?? draft.plan.filter((item) => item.enabled).map((item) => item.command_index);
                                return {
                                  ...current,
                                  [draft.draft_id]: event.target.checked
                                    ? [...existing, step.command_index].sort((a, b) => a - b)
                                    : existing.filter((index) => index !== step.command_index),
                                };
                              })}
                            />
                            <span><strong>{step.label}</strong><small>{step.action_id}</small></span>
                          </label>
                        );
                      })}
                      <div className="ai-plan-strength">
                        <span>{t("partner.strength")}</span>
                        <Knob label={t("partner.strength")} value={planStrength[draft.draft_id] ?? draft.strength} min={0} max={1} step={0.05} defaultValue={draft.strength}
                          format={value => `${Math.round(value * 100)}%`} onChange={value => setPlanStrength(current => ({ ...current, [draft.draft_id]: value }))} onCommit={() => {}} />
                      </div>
                      <button
                        className="secondary"
                        onClick={() => void run(async () => {
                          await invoke("edit_draft_plan", {
                            draftId: draft.draft_id,
                            enabledCommandIndices: planSelections[draft.draft_id] ?? draft.plan.filter((item) => item.enabled).map((item) => item.command_index),
                            strength: planStrength[draft.draft_id] ?? draft.strength,
                          });
                          await refreshDraftProjection();
                        }, false)}
                      >{t("partner.updatePlan")}</button>
                    </fieldset>
                  )}
                  {draft.semantic_distance && (
                    <div className="semantic-chip">
                      {t("partner.semanticSpacing", { distance: draft.semantic_distance.nearest_distance === null ? "n/a" : draft.semantic_distance.nearest_distance.toFixed(3) })}
                    </div>
                  )}
                  <ul>
                    {draft.diff.changes.map((change, index) => (
                      <li key={`${draft.draft_id}-${index}`}>{diffLine(change)}</li>
                    ))}
                  </ul>
                  {previews[draft.draft_id] && (
                    <div className="preview-summary">
                      <strong>
                        {t("partner.fidelityTitle", { status: previews[draft.draft_id].fidelity.status })}
                      </strong>
                      {previews[draft.draft_id].fidelity.status !== "full" && (
                        <p>{t("partner.fidelityWarning")}</p>
                      )}
                      <span>
                        Δ LUFS{" "}
                        {previews[draft.draft_id].delta.integrated_lufs?.toFixed(2) ?? "n/a"} ·
                        Δ Peak{" "}
                        {previews[draft.draft_id].delta.true_peak_dbtp?.toFixed(2) ?? "n/a"} dB
                      </span>
                    </div>
                  )}
                  {draft.analysis_before && draft.analysis_after && (
                    <div className="analysis-diff" style={{ margin: "8px 0", fontSize: "0.9em" }}>
                      <strong style={{ display: "block", marginBottom: "4px" }}>{t("partner.analysisTitle")}</strong>
                        <table className="analysis-table">
                        <thead>
                          <tr style={{ borderBottom: "1px solid var(--line)" }}>
                            <th style={{ textAlign: "left", padding: "4px" }}>{t("partner.analysisHeaderMetric")}</th>
                            <th style={{ textAlign: "right", padding: "4px" }}>{t("partner.analysisHeaderBefore")}</th>
                            <th style={{ textAlign: "right", padding: "4px" }}>{t("partner.analysisHeaderAfter")}</th>
                            <th style={{ textAlign: "right", padding: "4px" }}>{t("partner.analysisHeaderDelta")}</th>
                          </tr>
                        </thead>
                        <tbody>
                          <tr style={{ borderBottom: "1px solid var(--line-soft)" }}>
                            <td style={{ padding: "4px" }}>{t("partner.metricLoudness")}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_before.loudness?.integrated_lufs?.toFixed(2) ?? "n/a"}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_after.loudness?.integrated_lufs?.toFixed(2) ?? "n/a"}</td>
                            <td style={{ textAlign: "right", padding: "4px", color: ((draft.analysis_after.loudness?.integrated_lufs ?? 0) - (draft.analysis_before.loudness?.integrated_lufs ?? 0)) >= 0 ? "green" : "red" }}>
                              {((draft.analysis_after.loudness?.integrated_lufs ?? 0) - (draft.analysis_before.loudness?.integrated_lufs ?? 0)).toFixed(2)}
                            </td>
                          </tr>
                          <tr style={{ borderBottom: "1px solid var(--line-soft)" }}>
                            <td style={{ padding: "4px" }}>{t("partner.metricCentroid")}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_before.spectrum?.centroid_hz?.toFixed(1) ?? "n/a"}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_after.spectrum?.centroid_hz?.toFixed(1) ?? "n/a"}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>
                              {((draft.analysis_after.spectrum?.centroid_hz ?? 0) - (draft.analysis_before.spectrum?.centroid_hz ?? 0)).toFixed(1)}
                            </td>
                          </tr>
                        </tbody>
                      </table>
                    </div>
                  )}
                  {draft.parent && (
                    <div className="lineage-map" style={{ margin: "8px 0", padding: "6px", backgroundColor: "var(--surface-2)", borderRadius: "4px", fontSize: "0.85em" }}>
                      <strong>{t("partner.lineage")}</strong>
                      <span>{t("partner.lineageBase", { id: draft.parent.slice(0, 8) })}</span>
                      <Icon name="arrowRight" />
                      <span style={{ padding: "2px 6px", backgroundColor: "var(--surface-2)", borderRadius: "3px", marginRight: "6px" }}>
                        {draft.routing === "replace" ? t("partner.lineageReplace") : draft.routing === "extend" ? t("partner.lineageExtend") : draft.routing === "adjust" ? t("partner.lineageAdjust") : draft.routing}
                      </span>
                      <Icon name="arrowRight" />
                      <span style={{ fontWeight: "bold" }}>{t("partner.lineageCurrent")}</span>
                    </div>
                  )}
                  <div className="refine-form">
                    <strong style={{ display: "block", marginBottom: "4px" }}>{t("partner.refineTitle")}</strong>
                    <div style={{ display: "flex", gap: "8px" }}>
                      <select
                        value={refineRouting[draft.draft_id] ?? "adjust"}
                        onChange={(e) => setRefineRouting(prev => ({ ...prev, [draft.draft_id]: e.target.value as any }))}
                        style={{ padding: "4px", fontSize: "0.9em" }}
                      >
                        <option value="adjust">{t("partner.refineAdjust")}</option>
                        <option value="extend">{t("partner.refineExtend")}</option>
                        <option value="replace">{t("partner.refineReplace")}</option>
                      </select>
                      <input
                        type="text"
                        placeholder={t("partner.refinePlaceholder")}
                        value={refineFeedback[draft.draft_id] ?? ""}
                        onChange={(e) => setRefineFeedback(prev => ({ ...prev, [draft.draft_id]: e.target.value }))}
                        style={{ flex: 1, padding: "4px", fontSize: "0.9em" }}
                      />
                      <button
                        onClick={() => {
                          const feedback = refineFeedback[draft.draft_id] || "精錬指示";
                          const routing = refineRouting[draft.draft_id] ?? "adjust";
                          void run(async () => {
                            await invoke("refine_draft", {
                              parentDraftId: draft.draft_id,
                              routing,
                              batchDelta: {
                                label: `Refine: ${feedback}`,
                                commands: []
                              },
                              rationaleRef: feedback
                            });
                            setRefineFeedback(prev => ({ ...prev, [draft.draft_id]: "" }));
                          });
                        }}
                        style={{ padding: "4px 12px", fontSize: "0.9em" }}
                      >
                        {t("partner.refineExecute")}
                      </button>
                    </div>
                  </div>
                  <div className="card-actions">
                    <button
                      className="secondary"
                      onClick={() =>
                        void run(async () => {
                          const result = await invoke<ComparePreviewResult>("compare_preview", {
                            draftId: draft.draft_id,
                            range: {
                              start_sample: 0,
                              end_sample: Math.max(1, (ui.project?.sample_rate ?? 48_000) * 10),
                            },
                          });
                          setPreviews((current) =>
                            addPreviewToCacheBudget(current, draft.draft_id, result),
                          );
                        }, false)
                      }
                    >
                      {t("partner.btnABRender")}
                    </button>
                    {previews[draft.draft_id] && (
                      <>
                        <button
                          className="secondary"
                          onClick={() => void playPreview(previews[draft.draft_id].base)}
                        >
                          {t("partner.btnACurrent")}
                        </button>
                        <button
                          className="secondary"
                          onClick={() => void playPreview(previews[draft.draft_id].proposed)}
                        >
                          {t("partner.btnBProposed")}
                        </button>
                      </>
                    )}
                    <button
                      onClick={() =>
                        void run(() =>
                          invoke("adopt_draft", { draftId: draft.draft_id }),
                        )
                      }
                    >
                      {t("partner.btnAdopt")}
                    </button>
                    <button
                      className="secondary"
                      onClick={() =>
                        void run(() =>
                          invoke("reject_draft", { draftId: draft.draft_id }),
                        )
                      }
                    >
                      {t("partner.btnReject")}
                    </button>
                    <button
                      className="secondary"
                      onClick={() => void run(async () => {
                        await invoke("cancel_draft", { draftId: draft.draft_id });
                        await refreshDraftProjection();
                      }, false)}
                    >{t("partner.cancel")}</button>
                  </div>
                </article>
              ))
            )}
          </div>
          {inactiveDrafts.length > 0 && (
            <div className="inactive-drafts">
              <span>
                {t("partner.retainedDrafts", { count: inactiveDrafts.length })}
              </span>
              <button
                className="secondary"
                onClick={() => void run(() => invoke("clean_drafts"))}
              >
                {t("partner.btnClean")}
              </button>
              {inactiveDrafts.map((draft) => (
                <article key={draft.draft_id} className="inactive-draft-row">
                  <span><strong>{draft.label}</strong><small>{draft.status}{draft.failure_reason ? ` · ${draft.failure_reason}` : ""}</small></span>
                  {(draft.status === "outdated" || draft.status === "failed") && (
                    <button onClick={() => void run(async () => {
                      await invoke("retry_draft", { draftId: draft.draft_id });
                      await refreshDraftProjection();
                    }, false)}>{t("partner.retry")}</button>
                  )}
                </article>
              ))}
            </div>
          )}
        </section>}

        {contextTab === "inspector" && (
          <div id="context-panel-inspector" role="tabpanel"><ContextInspector
            selection={(
              selectedClip
                ? { kind: "clip", track: selectedClip.track, clip: selectedClip.clip }
                : selectedTrack
                ? { kind: "track", track: selectedTrack }
                : { kind: "none" }
            ) satisfies InspectorSelection}
            sampleRate={ui.project.sample_rate}
            busy={ui.busy}
            onApplyBatch={(batch) => {
              // Abstract controls can insert multiple effects in one structural batch. Fence the
              // commit to the projection that produced that batch so a second gesture cannot
              // duplicate the chain while the first revision is still being reconciled.
              void applyBatch(batch, "ui", undefined, ui.project?.revision);
            }}
            onOpenPartner={() => revealContextPanel("partner")}
            onShowDeviceChain={() => { setBottomTab("device"); closeContext(); }}
            onShowClipDetail={() => { setBottomTab("clip"); closeContext(); }}
            terminologyMode={appSettings?.general.terminology_mode ?? "friendly"}
          /></div>
        )}

        {contextTab === "analysis" && <section className="http-grants">
          <div className="section-heading">
            <div>
              <h2>{t("mcp.title")}</h2>
              <span>{t("http.grantsCount", { count: httpGrants.length })}</span>
            </div>
            <button
              onClick={() =>
                void run(async () => {
                  const approved = await invoke<ApprovedHttpGrant>("approve_http_grant", {
                    label: t("mcp.clientLabel"),
                  });
                  setNewHttpToken(approved.token);
                  await refreshHttpGrants();
                }, false)
              }
            >
              {t("http.btnApprove")}
            </button>
          </div>

          <div style={{ margin: "10px 0", fontSize: "13px", padding: "8px 12px", backgroundColor: "var(--surface-2)", borderRadius: "4px" }}>
            <strong>{t("mcp.endpoint")}</strong> <code style={{ fontSize: "11px" }}>{mcpUrl ?? t("mcp.notBound")}</code>
          </div>

          {newHttpToken && (
            <div className="notice" style={{ marginBottom: "16px" }}>
              <strong>{t("http.newTokenTitle")}</strong>
              <div style={{ display: "flex", gap: "8px", alignItems: "center", marginTop: "6px" }}>
                <code style={{ flex: 1, wordBreak: "break-all", fontSize: "11px" }}>{newHttpToken}</code>
                <button className="secondary" style={{ padding: "2px 8px", fontSize: "11px" }} onClick={() => navigator.clipboard.writeText(newHttpToken)}>{t("mcp.copy")}</button>
              </div>
            </div>
          )}

          {mcpUrl && (
            <div style={{ margin: "16px 0", fontSize: "12px", display: "flex", flexDirection: "column", gap: "10px" }}>
              <div>
                <strong style={{ display: "block", marginBottom: "4px" }}>{t("mcp.httpDescriptor")}</strong>
                <div style={{ position: "relative" }}>
                  <pre style={{ margin: 0, padding: "8px", background: "var(--surface-0)", color: "var(--text-secondary)", borderRadius: "4px", overflowX: "auto", fontSize: "11px", whiteSpace: "pre-wrap", wordBreak: "break-all" }}>
                    {httpMcpDescriptor}
                  </pre>
                  <button className="secondary" style={{ position: "absolute", right: "6px", top: "6px", padding: "2px 6px", fontSize: "10px" }} onClick={() => navigator.clipboard.writeText(httpMcpDescriptor)}>{t("mcp.copy")}</button>
                </div>
              </div>

              <div>
                <strong style={{ display: "block", marginBottom: "4px" }}>{t("mcp.stdioConfig")}</strong>
                <div style={{ position: "relative" }}>
                  <pre style={{ margin: 0, padding: "8px", background: "var(--surface-0)", color: "var(--text-secondary)", borderRadius: "4px", overflowX: "auto", fontSize: "11px", whiteSpace: "pre-wrap" }}>
                    {stdioMcpConfig}
                  </pre>
                  <button className="secondary" style={{ position: "absolute", right: "6px", top: "6px", padding: "2px 6px", fontSize: "10px" }} onClick={() => navigator.clipboard.writeText(stdioMcpConfig)}>{t("mcp.copy")}</button>
                </div>
              </div>
            </div>
          )}

          <div className="grant-list">
            {httpGrants.map((grant) => (
              <div key={grant.id}>
                <span>{grant.label}</span>
                <button
                  className="secondary"
                  onClick={() =>
                    void run(async () => {
                      await invoke("revoke_http_grant", { grantId: grant.id });
                      await refreshHttpGrants();
                    }, false)
                  }
                >
                  {t("http.btnRevoke")}
                </button>
              </div>
            ))}
          </div>
        </section>}

        {contextTab === "history" && <section id="context-panel-history" role="tabpanel" className="history-section">
          <div className="section-heading">
            <div>
              <h2>{t("history.title")}</h2>
              <span>{t("history.subtitle")}</span>
            </div>
          </div>
          <div className="history-list" data-testid="history-session-list">
            {history.length === 0 && priorHistory.length === 0 && (
              <p className="history-empty">{t("history.empty")}</p>
            )}
            {history.map((entry) => (
              <article key={entry.history_entry_id}>
                <div>
                  <strong>{entry.label}</strong>
                  <span>{actorLabel(entry.actor)} · {entry.source}</span>
                </div>
                <small>
                  {t("history.changesCount", { count: entry.diff_summary.change_count })} ·{" "}
                  {entry.diff_summary.operations.join(", ")} · Snapshot {entry.base_snapshot_id} → {entry.resulting_snapshot_id} · Undo: {entry.undo_label}
                </small>
              </article>
            ))}
          </div>
          {priorHistory.length > 0 && <>
            {/* history.jsonl stores labels and command kinds only, so entries from
                earlier sessions are shown for audit but cannot be undone. */}
            <div className="section-heading">
              <div>
                <h2>{t("history.priorTitle")}</h2>
                <span>{t("history.priorSubtitle")}</span>
              </div>
            </div>
            <div className="history-list prior" data-testid="history-prior-list">
              {ui.project?.prior_history_truncated && (
                <p className="history-empty">{t("history.priorTruncated")}</p>
              )}
              {/* `history_entry_id` restarts at 1 in every session, so the log can
                  hold several entries with the same id; the append order is the
                  only stable key. */}
              {priorHistory.map((entry, index) => (
                <article key={`prior-${index}-${entry.history_entry_id}`}>
                  <div>
                    <strong>{entry.label}</strong>
                    <span>{entry.actor === "ai" ? t("history.actorAi") : t("history.actorUser")}</span>
                  </div>
                  <small>
                    {t("history.revisionLabel", { revision: entry.revision })} ·{" "}
                    {entry.command_kinds.join(", ")}
                  </small>
                </article>
              ))}
            </div>
          </>}
        </section>}
      </aside>
      <footer className="status-bar">
        <div className="session-notices">
        {ui.project.load_notice && (
          <div className="notice">{ui.project.load_notice}</div>
        )}
        {templateNotice && (
          <div className="notice" role="status">
            <span>{templateNotice}</span>
            <button onClick={() => setTemplateNotice(null)} aria-label={t("error.dismiss")}>
              <Icon name="close" />
            </button>
          </div>
        )}
        {ui.error && <div className="error" role="alert"><span>{ui.error}</span><button onClick={() => dispatch({ type: "error", error: null })} aria-label={t("error.dismiss")}><Icon name="close" /></button></div>}
        {syncBanner === "stale" && (
          <div className="notice" role="status" data-testid="sync-stale-banner">
            {t("sync.stale")}
            <button style={{ marginLeft: 8 }} onClick={retrySync}>{t("sync.retry")}</button>
          </div>
        )}
        </div>
        <span>{backend?.state ?? "unknown"}</span><span>{ui.project.sample_rate / 1000} kHz</span><details className="audio-event-history">
          <summary>{t("statusbar.audioEvents", { count: backend?.events.length ?? 0 })}</summary>
          <div>{backend?.events.length ? backend.events.map((event, index) => <p key={index}>{event}</p>) : t("statusbar.noAudioEvents")}</div>
        </details>
        <div className="session-activity">
          {ui.busy && !isSaving && <span role="status" className="command-activity"><ProgressIndicator label={t("app.applying")} />{t("app.applying")}</span>}
        {importActivity && <div className="import-activity" role="status" aria-live="polite">
          <ProgressIndicator label={t("import.loading")} value={importActivity.progress} />
          <div className="import-activity-header">
            <div>
              <strong>{t("import.loading")}</strong>
              <span title={importActivity.fileName}>{importActivity.fileName}</span>
              <small>{importActivity.current} / {importActivity.total}</small>
              {importActivity.stage && importStageKey(importActivity.stage) && (
                <small className="import-activity-stage">
                  ({t(importStageKey(importActivity.stage)!)})
                </small>
              )}
            </div>
            {importActivity.jobId && (
              <button
                type="button"
                className="import-cancel-button"
                aria-label={t("import.cancel")}
                onClick={async () => {
                  try {
                    await invoke("cancel_import", { jobId: importActivity.jobId });
                  } catch (e) {
                    dispatch({ type: "error", error: errorMessage(e) });
                  }
                }}
              >
                {t("import.cancel")}
              </button>
            )}
          </div>

        </div>}
          {ui.project.recording.recording && <span className="recording-preview">REC +{ui.project.recording.preview_frames} smp · input {Math.round(ui.project.recording.input_level * 100)}%{ui.project.recording.received_note !== null ? ` · MIDI ${ui.project.recording.received_note}` : ""}</span>}
          {ui.project.recording.dropped_samples > 0 && <span role="alert" className="recording-drop">{t("recording.overflow", { count: ui.project.recording.dropped_samples })}</span>}
        </div><span data-testid="statusbar-tracks" data-track-count={tracks.length} data-revision={ui.project.revision}>{t("statusbar.tracksCount", { count: tracks.length })}</span><span>{ui.project.media_issues?.length ? t("statusbar.warningsCount", { count: ui.project.media_issues.length }) : t("statusbar.noWarnings")}</span><button onClick={() => setPaletteOpen(true)}>{t("statusbar.btnCommands")}</button>
      </footer>
      {paletteOpen && <div className="palette-backdrop" onMouseDown={() => setPaletteOpen(false)}>
        <section className="command-palette" role="dialog" aria-modal="true" aria-label={t("palette.availableCommands")} onMouseDown={(event) => event.stopPropagation()}>
          <label><Icon name="search" /><input autoFocus value={paletteQuery} onChange={(event) => setPaletteQuery(event.target.value)} placeholder={t("palette.searchPlaceholder")} /><kbd>ESC</kbd></label>
          <p className="tree-label">{t("palette.availableCommands")}</p>
          {paletteCommands.filter((item) => item.label.toLowerCase().includes(paletteQuery.toLowerCase())).map((item) => <button key={item.label} onClick={() => { item.action(); setPaletteOpen(false); setPaletteQuery(""); }}><Icon name={item.icon} /><strong>{item.label}</strong><small>{item.icon !== "partner" ? t("palette.commandMeta") : t("palette.partnerRequestMeta")}</small></button>)}
        </section>
      </div>}
      {showExportDialog && (
        <div className="export-dialog-backdrop" onClick={() => !isExporting && setShowExportDialog(false)}>
          <div className="export-dialog-content" role="dialog" aria-modal="true" aria-labelledby="export-title" onClick={(e) => e.stopPropagation()}>
            <h3 id="export-title">{t("export.title")}</h3>

            <div className="export-field">
              <label>{t("export.outputPath")}</label>
              <div className="path-row">
                <input
                  type="text"
                  value={exportConfig.output_path}
                  onChange={(e) => setExportConfig({ ...exportConfig, output_path: e.target.value })}
                  placeholder="/path/to/output.wav"
                  disabled={isExporting}
                />
                <button
                  type="button"
                  disabled={isExporting}
                  onClick={async () => {
                    try {
                      const res = await invoke<string | null>("plugin:dialog|save", {
                        options: {
                          title: t("export.selectPath"),
                          filters: [{ name: "WAV Audio", extensions: ["wav"] }]
                        }
                      });
                      if (res) {
                        setExportConfig({ ...exportConfig, output_path: res });
                      }
                    } catch (e) {
                      console.error("Failed to open save dialog:", e);
                    }
                  }}
                >
                  {t("export.browse")}
                </button>
              </div>
            </div>

            <div className="export-field">
              <label>{t("export.sampleRate")}</label>
              <select
                value={exportConfig.target_hz}
                onChange={(e) => setExportConfig({ ...exportConfig, target_hz: parseInt(e.target.value) })}
                disabled={isExporting}
              >
                <option value={44100}>44.1 kHz</option>
                <option value={48000}>48.0 kHz</option>
                <option value={88200}>88.2 kHz</option>
                <option value={96000}>96.0 kHz</option>
              </select>
            </div>

            <div className="export-field">
              <label>{t("export.bitDepth")}</label>
              <select
                value={exportConfig.bits_per_sample}
                onChange={(e) => setExportConfig({ ...exportConfig, bits_per_sample: parseInt(e.target.value) })}
                disabled={isExporting}
              >
                <option value={16}>{t("export.bit16")}</option>
                <option value={24}>{t("export.bit24")}</option>
                <option value={32}>{t("export.bit32")}</option>
              </select>
            </div>

            <div className="export-field">
              <label>{t("export.range")}</label>
              <select
                value={exportConfig.range_kind}
                onChange={(e) => setExportConfig({ ...exportConfig, range_kind: e.target.value as "all" | "loop" })}
                disabled={isExporting}
              >
                <option value="all">{t("export.rangeAll")}</option>
                <option value="loop">{t("export.rangeLoop")}</option>
              </select>
            </div>

            <div className="export-field checkbox-field">
              <input
                type="checkbox"
                id="export-is-stem"
                checked={exportConfig.is_stem}
                onChange={(e) => setExportConfig({ ...exportConfig, is_stem: e.target.checked })}
                disabled={isExporting}
              />
              <label htmlFor="export-is-stem">{t("export.stems")}</label>
            </div>

            <div className="export-field">
              <label>{t("export.tailSeconds")}</label>
              <input
                type="number"
                min={0}
                max={120}
                step={0.1}
                value={exportConfig.tail_seconds}
                onChange={(e) => setExportConfig({ ...exportConfig, tail_seconds: Number(e.target.value) })}
                disabled={isExporting}
              />
            </div>

            <div className="export-feedback-slot">
            {exportProgress && (
              <div className="export-progress-container">
                {!exportProgress.done && <ProgressIndicator variant="bar" label={t("export.title")}
                  value={exportProgressReceived ? exportProgress.progress : undefined} />}
                <div className="progress-status" role="status">
                  {exportProgress.done ? (
                    exportProgress.error ? (
                      <span className="export-error">{t("export.error", { message: exportProgress.error })}</span>
                    ) : (
                      <span className={exportProgress.degraded ? "export-error" : "export-success"}>
                        {exportProgress.degraded
                          ? t("export.completedDegraded", { warnings: exportProgress.warnings.join(", ") })
                          : t("export.completed")}
                      </span>
                    )
                  ) : (
                    <span>
                      {exportProgressReceived ? `${t("export.exporting")} ${Math.round(exportProgress.progress * 100)}%` : t("export.preparing")}
                      {exportProgress.current_track && ` (${exportProgress.current_track})`}
                    </span>
                  )}
                </div>
              </div>
            )}

            </div>
            <div className="export-actions">
              {isExporting && (
                <button className="btn-cancel" onClick={() => void invoke("cancel_export")}>
                  {t("export.cancel")}
                </button>
              )}
              {!isExporting && (
                <button className="btn-cancel" onClick={() => {
                  setShowExportDialog(false);
                  setExportProgress(null);
                }}>
                  {t("export.close")}
                </button>
              )}
              <button
                className="btn-confirm"
                disabled={isExporting || !exportConfig.output_path}
                onClick={startExport}
              >
                {t("export.start")}
              </button>
            </div>
          </div>
        </div>
      )}
      {showSettings && appSettings && (
        <SettingsModal
          settings={appSettings}
          outputDevices={outputDevices}
          inputDevices={inputDevices}
          actualSampleRate={backend?.actual_sample_rate ?? null}
          actualBufferSize={backend?.actual_buffer_size ?? null}
          busy={settingsBusy}
          notice={settingsNotice}
          error={settingsError}
          onChangeLanguage={(lang) => {
            setLanguage(lang);
            if (appSettings) {
              void persistSettings(
                { ...appSettings, general: { ...appSettings.general, language: lang } },
                false,
              );
            }
          }}
          onChangeTerminology={(terminology_mode) => {
            if (appSettings) {
              void persistSettings(
                { ...appSettings, general: { ...appSettings.general, terminology_mode } },
                false,
              );
            }
          }}
          onChangeAudio={(audio) => setAppSettings((prev) => (prev ? { ...prev, audio } : prev))}
          onApplyAudio={() => {
            if (appSettings) void persistSettings(appSettings, true);
          }}
          onChangeAi={(ai) => {
            setAppSettings((prev) => {
              const updated = prev ? { ...prev, ai } : prev;
              if (updated) void persistSettings(updated, false);
              return updated;
            });
          }}
          onClose={() => setShowSettings(false)}
          onInsertPlugin={handleInsertPluginFromCatalog}
        />
      )}
      {showSaveTemplate && (
        <SaveTemplateModal
          onClose={() => setShowSaveTemplate(false)}
          onSaved={(entry) => {
            setTemplateNotice(`${t("template.saved")}: ${entry.name}`);
            setTimeout(() => setTemplateNotice(null), 5000);
          }}
        />
      )}
      {showShortcutsHelp && (
        <div className="settings-modal-backdrop export-dialog-backdrop" onClick={() => setShowShortcutsHelp(false)}>
          <div className="settings-modal" role="dialog" aria-modal="true" aria-labelledby="shortcuts-dialog-title" onClick={(e) => e.stopPropagation()}
            onKeyDown={event => {
              if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); setShowShortcutsHelp(false); }
              if (event.key !== "Tab") return;
              const buttons = event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)");
              const first = buttons[0], last = buttons[buttons.length - 1];
              if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); }
              else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus(); }
            }}>
            <div className="modal-header">
              <h2 id="shortcuts-dialog-title">{t("shortcuts.title")}</h2>
              <button className="close-button" aria-label={t("shortcuts.close")} onClick={() => setShowShortcutsHelp(false)}><Icon name="close" /></button>
            </div>
            <div className="modal-body" style={{ overflowY: "auto", maxHeight: "400px" }}>
              <div style={{ display: "grid", gridTemplateColumns: "auto 1fr", gap: "12px", padding: "8px" }}>
                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>Space</kbd>
                <span>{t("shortcuts.space")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>R</kbd>
                <span>{t("shortcuts.r")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>⌘Z / Ctrl+Z</kbd>
                <span>{t("shortcuts.undo")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>⌘⇧Z / Ctrl+⇧Z</kbd>
                <span>{t("shortcuts.redo")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>⌘S / Ctrl+S</kbd>
                <span>{t("shortcuts.save")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>Delete / Backspace</kbd>
                <span>{t("shortcuts.delete")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>⌘D / Ctrl+D</kbd>
                <span>{t("shortcuts.duplicate")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>⌘E / Ctrl+E</kbd>
                <span>{t("shortcuts.split")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>M</kbd>
                <span>{t("shortcuts.mute")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>L</kbd>
                <span>{t("shortcuts.loop")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>+ / -</kbd>
                <span>{t("shortcuts.zoom")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>0</kbd>
                <span>{t("shortcuts.home")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>⇧F</kbd>
                <span>{t("shortcuts.fit")}</span>

                <kbd style={{ background: "var(--surface-2)", padding: "2px 6px", borderRadius: "3px", justifySelf: "start" }}>?</kbd>
                <span>{t("shortcuts.help")}</span>
              </div>
            </div>
            <div className="modal-actions" style={{ justifyContent: "flex-end" }}>
              <button onClick={() => setShowShortcutsHelp(false)}>{t("shortcuts.close")}</button>
            </div>
          </div>
        </div>
      )}
      {showCloudConsentWarning && (
        <div className="export-dialog-backdrop" style={{ zIndex: 9999 }} onClick={() => { setShowCloudConsentWarning(false); setPendingPromptForConsent(null); }}>
          <div className="export-dialog-content" onClick={(e) => e.stopPropagation()} style={{ maxWidth: "450px" }}>
            <h3>{t("ai.consentTitle")}</h3>
            <p style={{ margin: "12px 0", fontSize: "13px", lineHeight: "1.4" }}>
              {t("ai.consentBody")}
            </p>
            <div className="export-actions" style={{ display: "flex", gap: "12px", justifyContent: "flex-end", marginTop: "16px" }}>
              <button className="btn-cancel" onClick={() => { setShowCloudConsentWarning(false); setPendingPromptForConsent(null); }}>{t("ai.consentCancel")}</button>
              <button className="btn-confirm" onClick={handleCloudConsentAgree}>{t("ai.consentAgree")}</button>
            </div>
          </div>
        </div>
      )}
    </main>
  );
}
