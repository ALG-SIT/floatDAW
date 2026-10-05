import { ClipPreview } from "./components/ClipPreview";
import { SongOverview, SectionNavigator } from "./components/SongMap";
import { songMap, type SongSection } from "./songMap";
import { ProgressIndicator } from "./components/ProgressIndicator";
import { Icon, type IconName } from "./components/Icon";
import GainReductionMeter from "./components/GainReductionMeter";
import EffectParamSlider from "./components/EffectParamSlider";
import GenericEffectParameterGrid, { metadataForEffect } from "./components/GenericEffectParameterGrid";
import DrumRackDevice from "./components/DrumRackDevice";
import SamplerRackDevice from "./components/SamplerRackDevice";
import { startAsyncPoll } from "./asyncPoll";
import { revealTransientScrollbar } from "./useScrollVisibility";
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
import { SNAP_MODES, type SnapMode } from "./arrangementEditing";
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
import { CommandPalette } from "./components/CommandPalette";
import { ShortcutsDialog, shortcutHint } from "./components/ShortcutsDialog";
import { TempoMapEditor } from "./components/TempoMapEditor";
import { useUndoNotice } from "./useUndoNotice";
import { TrackSends } from "./components/TrackSends";
import { ChannelStripInserts } from "./components/ChannelStripInserts";
import { LoopLibrary } from "./components/LoopLibrary";
import {
  BrowserPluginResults,
  filterCatalogPlugins,
  PluginCatalogBrowser,
  type BuiltinPluginBrowserEntry,
} from "./components/PluginCatalogBrowser";
import { InstrumentCatalogPicker } from "./components/InstrumentCatalogPicker";
import { SynthDevice, SYNTH_DEFAULTS, SYNTH_PRESETS } from "./components/SynthDevice";
export { SYNTH_DEFAULTS, SYNTH_PRESETS } from "./components/SynthDevice";
import { formatMessage, resolveLanguage, useI18n } from "./i18n";
import type { MessageKey } from "./locales/en";

export interface ChatMessage {
  id: string;
  role: "user" | "model";
  content: string;
  provider?: string;
  scope?: string;
  draftId?: string;
  route?: AiRouteSummary;
  streaming?: boolean;
  sourcePrompt?: string;
  proposalStatus?: "not_requested" | "ready" | "needs_repair";
  validationErrors?: { code: string; message: string }[];
  planArtifacts?: { stage: string; status: string; content: unknown }[];
}

interface AiRouteSummary {
  mode: "answer_only" | "answer_with_project_context" | "propose_project_edit" | "ask_clarifying_question";
  project_summary: boolean;
  selection_detail: boolean;
  timeline_structure: boolean;
  plugin_catalog: boolean;
  action_catalog: boolean;
  command_schema: boolean;
  source: "deterministic" | "jev" | "fallback";
  reason: string;
  confidence: number | null;
}

export type AiScopeMode = "project" | "selection";

export function resolveAiScope(
  mode: AiScopeMode,
  selection: { trackId?: string | null; clipId?: string | null },
): { trackId: string | null; clipId: string | null } {
  if (mode === "selection" && selection.trackId) {
    return { trackId: selection.trackId, clipId: selection.clipId ?? null };
  }
  return { trackId: null, clipId: null };
}

type AiPlanStep = Draft["plan"][number];

const PLAN_TRACK_CREATION = new Set(["add_clip", "insert_effect", "add_notes", "add_midi_events"]);
const PLAN_CLIP_CREATION = new Set(["add_notes", "add_midi_events"]);

export function planDependencies(plan: AiPlanStep[]): Map<number, number[]> {
  const trackAdd = plan.find((step) => step.action_id === "add_track")?.command_index;
  const clipAdd = plan.find((step) => step.action_id === "add_clip")?.command_index;
  const dependencies = new Map<number, number[]>();
  for (const step of plan) {
    const required: number[] = [];
    if (trackAdd !== undefined && PLAN_TRACK_CREATION.has(step.action_id) && step.command_index !== trackAdd) {
      required.push(trackAdd);
    }
    if (clipAdd !== undefined && PLAN_CLIP_CREATION.has(step.action_id) && step.command_index !== clipAdd) {
      required.push(clipAdd);
    }
    if (required.length > 0) dependencies.set(step.command_index, required);
  }
  return dependencies;
}

export function updatePlanSelection(
  plan: AiPlanStep[],
  selectedIndices: number[],
  commandIndex: number,
  enabled: boolean,
): number[] {
  const dependencies = planDependencies(plan);
  const selected = new Set(selectedIndices);
  if (enabled) {
    const addDependencies = (index: number) => {
      for (const dependency of dependencies.get(index) ?? []) {
        if (!selected.has(dependency)) {
          selected.add(dependency);
          addDependencies(dependency);
        }
      }
      selected.add(index);
    };
    addDependencies(commandIndex);
  } else {
    const removeDependents = (index: number) => {
      selected.delete(index);
      for (const [dependent, required] of dependencies) {
        if (required.includes(index) && selected.has(dependent)) removeDependents(dependent);
      }
    };
    removeDependents(commandIndex);
  }
  return [...selected].sort((a, b) => a - b);
}

export function canUseAdjustRouting(plan: AiPlanStep[]): boolean {
  const parameterOnly = new Set([
    "set_track_param", "set_effect_param", "set_effect_enabled", "set_clip_gain",
    "set_clip_pitch", "set_note_velocity", "set_midi_event_value", "set_fade",
    "set_crossfade", "set_tempo", "set_tempo_change_bpm", "set_meter_change_value",
    "set_loop_region",
  ]);
  return plan.length > 0 && plan.every((step) => parameterOnly.has(step.action_id));
}
import { EmptyTimelinePrompt } from "./components/EmptyTimelinePrompt";
import { MarkdownMessage } from "./components/MarkdownMessage";
import { useModalFocus } from "./useModalFocus";
import { TransportOptions } from "./components/TransportOptions";
import { ContextInspector } from "./components/ContextInspector";
import type { InspectorSelection } from "./components/ContextInspector";
import { buildAbstractTrackBatch } from "./components/ContextInspector";
import type { AbstractControl } from "./components/ContextInspector";
import { ProjectStart } from "./components/ProjectStart";
import { CloseButton } from "./components/CloseButton";
import { formatPluginIdName } from "./components/PluginEditorPage";
export { metadataForEffect } from "./components/GenericEffectParameterGrid";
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
import { automationTargetDetails } from "./automationTarget";
import {
  runImportJob,
  IMPORT_FAILED_MARKER,
  IMPORT_CANCELLED_MARKER,
  type ImportProgressPayload,
} from "./importJob";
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
  PluginCatalogSnapshot,
  PluginScanStatus,
  PluginBusLayout,
  PluginBusPort,
  SendRoute,
  TransportView,
} from "./types";
import { formatMusicalTick } from "./renderer";

type TranslateFn = (key: MessageKey, vars?: Record<string, string | number>) => string;
const defaultT: TranslateFn = (key, vars) => formatMessage("en", key, vars);

/** Platform-appropriate primary-modifier label used by visible shortcut hints. */
export function primaryShortcutLabel(key: string, platform?: string): string {
  const detectedPlatform = platform ?? (typeof navigator === "undefined" ? "" : navigator.platform);
  return /mac|iphone|ipad|ipod/i.test(detectedPlatform) ? `⌘${key}` : `Ctrl+${key}`;
}

export function isPrimaryShortcut(event: Pick<KeyboardEvent, "ctrlKey" | "metaKey" | "key">, key: string): boolean {
  return (event.ctrlKey || event.metaKey) && event.key.toLocaleLowerCase() === key.toLocaleLowerCase();
}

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

function objectValue(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

function diffLine(change: DiffChange, t: (key: MessageKey, vars?: Record<string, string | number>) => string): string {
  const operationKeys: Record<DiffChange["operation"], MessageKey> = {
    add: "partner.diffOperationAdd",
    delete: "partner.diffOperationDelete",
    set: "partner.diffOperationSet",
    move: "partner.diffOperationMove",
    split: "partner.diffOperationSplit",
    trim: "partner.diffOperationTrim",
    set_timebase: "partner.diffOperationSetTimebase",
  };
  const targetKeys: Record<DiffChange["target"]["type"], MessageKey> = {
    project: "partner.diffTargetProject",
    media: "partner.diffTargetMedia",
    track: "partner.diffTargetTrack",
    clip: "partner.diffTargetClip",
    tempo_change: "partner.diffTargetTempo",
    marker: "partner.diffTargetMarker",
    effect: "partner.diffTargetEffect",
    creative_intent: "partner.diffTargetProject",
  };
  const after = objectValue(change.after);
  const payload = objectValue(after?.value) ?? after;
  let target = t(targetKeys[change.target.type]);
  if (change.target.type === "track") {
    const name = typeof payload?.name === "string" ? payload.name : null;
    if (name) target = t("partner.diffTrackName", { name });
  } else if (change.target.type === "clip" && change.operation === "add") {
    const clipState = objectValue(payload?.clip) ?? payload;
    const content = objectValue(clipState?.content);
    const contentValue = objectValue(content?.value) ?? content;
    const notes = Array.isArray(contentValue?.notes) ? contentValue.notes.length : null;
    const extent = objectValue(clipState?.extent);
    const ticks = typeof extent?.len === "number" ? extent.len : null;
    const bars = ticks === null ? null : Math.max(1, Math.ceil(ticks / 960_000));
    if (content?.type === "midi" && notes !== null && bars !== null) {
      target = t("partner.diffMidiClip", { notes, bars });
    } else if (content?.type === "midi") {
      target = t("partner.diffMidi");
    }
  }
  return t("partner.diffSummary", { operation: t(operationKeys[change.operation]), target });
}

function executionStatusLabel(status: Draft["execution_status"], t: (key: MessageKey) => string): string {
  const keys: Record<Draft["execution_status"], MessageKey> = {
    queued: "partner.statusQueued",
    preparing: "partner.statusPreparing",
    processing: "partner.statusProcessing",
    preview_available: "partner.statusPreview",
    applying: "partner.statusApplying",
    applied: "partner.statusApplied",
    failed: "partner.statusFailed",
    cancelled: "partner.statusCancelled",
    outdated: "partner.statusOutdated",
  };
  return t(keys[status]);
}

function planStepLabel(step: AiPlanStep, t: (key: MessageKey) => string): string {
  const keys: Record<string, MessageKey> = {
    add_track: "partner.actionAddTrack",
    add_clip: "partner.actionAddClip",
    add_notes: "partner.actionAddNotes",
    insert_effect: "partner.actionAddEffect",
    set_track_param: "partner.actionSetTrack",
    set_effect_param: "partner.actionSetEffect",
  };
  return keys[step.action_id] ? t(keys[step.action_id]) : step.label;
}

function routeSourceLabel(source: AiRouteSummary["source"], t: (key: MessageKey) => string): string {
  const keys: Record<AiRouteSummary["source"], MessageKey> = {
    deterministic: "partner.routeSourceDeterministic",
    jev: "partner.routeSourceJev",
    fallback: "partner.routeSourceFallback",
  };
  return t(keys[source]);
}

function routeModeLabel(mode: AiRouteSummary["mode"], t: (key: MessageKey) => string): string {
  const keys: Record<AiRouteSummary["mode"], MessageKey> = {
    answer_only: "partner.routeModeAnswerOnly",
    answer_with_project_context: "partner.routeModeProject",
    propose_project_edit: "partner.routeModeEdit",
    ask_clarifying_question: "partner.routeModeClarify",
  };
  return t(keys[mode]);
}

function routeReasonLabel(reason: string, t: (key: MessageKey) => string): string {
  const keys: Record<string, MessageKey> = {
    explicit_edit_request: "partner.routeReasonExplicitEdit",
    explicit_project_reference: "partner.routeReasonProjectReference",
    no_active_project: "partner.routeReasonNoProject",
    jev_classified_ambiguous_request: "partner.routeReasonJevAmbiguous",
    fallback_project_context: "partner.routeReasonFallbackProject",
    fallback_no_project: "partner.routeReasonFallbackNoProject",
    fallback_jev_low_confidence: "partner.routeReasonFallbackLowConfidence",
    fallback_jev_unavailable: "partner.routeReasonFallbackUnavailable",
  };
  return t(keys[reason] ?? "partner.routeReasonFallbackProject");
}

function aiStageLabel(stage: "routing" | "context_preparation" | "generation" | "validation", t: (key: MessageKey) => string): string {
  const keys: Record<typeof stage, MessageKey> = {
    routing: "partner.stageRouting",
    context_preparation: "partner.stageContext",
    generation: "partner.stageGeneration",
    validation: "partner.stageValidation",
  };
  return t(keys[stage]);
}

function canRetryPlugin(status: PluginHealthStatus): boolean {
  return status === "crashed" || status === "unavailable" || status === "bypassed_unhealthy";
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
export const PIANO_ROLL_MIN_DOCK_HEIGHT = 280;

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
  return ((preview.base.audio?.length ?? 0) + (preview.proposed.audio?.length ?? 0)) * Float64Array.BYTES_PER_ELEMENT;
}

export function decodePreviewPcm(payload: ArrayBuffer | Uint8Array | number[]): Float32Array {
  const bytes = payload instanceof ArrayBuffer
    ? new Uint8Array(payload)
    : payload instanceof Uint8Array
      ? payload
      : Uint8Array.from(payload);
  if (bytes.byteLength % Float32Array.BYTES_PER_ELEMENT !== 0) {
    throw new Error("Preview PCM response is not aligned to f32 samples");
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const samples = new Float32Array(bytes.byteLength / Float32Array.BYTES_PER_ELEMENT);
  for (let index = 0; index < samples.length; index += 1) {
    samples[index] = view.getFloat32(index * Float32Array.BYTES_PER_ELEMENT, true);
  }
  return samples;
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
      {healthEntry?.reason && ` (${healthEntry.reason})`}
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

const TRACK_PARAM_LABEL_KEYS: Record<string, MessageKey> = {
  volume: "contextInspector.track.volumeLabel",
  pan: "contextInspector.track.panLabel",
  mute: "contextInspector.track.muteLabel",
  solo: "contextInspector.track.soloLabel",
};

function makeSetTrackCommand(
  track: string,
  value: TrackParamValue,
  trackName?: string,
  t: TranslateFn = defaultT,
): Batch {
  const paramKey = TRACK_PARAM_LABEL_KEYS[value.type];
  const paramLabel = paramKey ? t(paramKey) : value.type;
  return {
    label: trackName
      ? t("cmd.setTrackParamNamed", { param: paramLabel, track: trackName })
      : t("cmd.setTrackParam", { param: paramLabel }),
    commands: [{ kind: "set_track_param", payload: { track, value } }],
  };
}

export function makeSetEffectParamCommand(
  effect: TrackDetail["effects"][number],
  paramId: string,
  value: number,
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.setEffectParam", { effect: effect.plugin_id.id, param: paramId }),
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

export const BUILTIN_INSTRUMENT_CATALOG = [
  { id: "float.synth", key: "synth" },
  { id: "float.drums", key: "drums" },
  { id: "float.sampler", key: "sampler" },
] as const;

/** Title of one built-in instrument, keyed by its provider-defined id. */
export const BUILTIN_INSTRUMENT_TITLES = {
  "float.synth": "synth.title",
  "float.drums": "drums.title",
  "float.sampler": "sampler.title",
} as const;

function builtinEffectBrowserEntries(t: TranslateFn): BuiltinPluginBrowserEntry[] {
  return BUILTIN_EFFECT_CATALOG.map((item) => ({
    plugin: {
      id: `builtin:${item.id}`,
      backend: "builtin",
      name: t(`effect.${item.key}.name`),
      role: "effect",
      available: true,
      enabled: true,
      bundle_path: null,
    },
    description: t(`effect.${item.key}.description`),
  }));
}

function builtinInstrumentBrowserEntries(t: TranslateFn): BuiltinPluginBrowserEntry[] {
  return BUILTIN_INSTRUMENT_CATALOG.map((item) => ({
    plugin: {
      id: `builtin:${item.id}`,
      backend: "builtin",
      name: t(BUILTIN_INSTRUMENT_TITLES[item.id]),
      role: "instrument",
      available: true,
      enabled: true,
      bundle_path: null,
    },
    description: t(`instrument.${item.key}.description`),
  }));
}

export function isInstrumentEffect(
  effect: TrackDetail["effects"][number],
  catalog: PluginCatalogEntry[] = [],
): boolean {
  if (effect.plugin_id.id in BUILTIN_INSTRUMENT_TITLES) return true;
  const backend = effect.plugin_id.backend === "built_in" ? "builtin" : effect.plugin_id.backend;
  return catalog.some((plugin) => plugin.id === `${backend}:${effect.plugin_id.id}` && plugin.role === "instrument");
}

/** Get localized or clean display name for any effect (built-in instrument, built-in effect, catalog plugin, or AU/VST3) */
export function getEffectDisplayName(
  effect: TrackDetail["effects"][number],
  pluginNames: { id: string; name: string }[],
  t: (key: MessageKey, vars?: Record<string, string | number>) => string,
): string {
  if (effect.plugin_id.id in BUILTIN_INSTRUMENT_TITLES) {
    return t(BUILTIN_INSTRUMENT_TITLES[effect.plugin_id.id as keyof typeof BUILTIN_INSTRUMENT_TITLES]);
  }
  const builtinEffect = BUILTIN_EFFECT_CATALOG.find((item) => item.id === effect.plugin_id.id);
  if (builtinEffect) {
    return t(`effect.${builtinEffect.key}.name`);
  }
  const matched = pluginNames.find((p) => p.id === `${effect.plugin_id.backend}:${effect.plugin_id.id}`);
  if (matched?.name) {
    return matched.name;
  }
  return formatPluginIdName(effect.plugin_id.backend, effect.plugin_id.id);
}

export const DESTRUCTIVE_COMMAND_KINDS = new Set<string>([
  "delete_track",
  "delete_clip",
  "delete_marker",
  "delete_tempo_change",
  "delete_meter_change",
  "replace_plugin_chain",
  "clear_automation",
  "delete_automation_point",
  "remove_send",
]);

export function isDestructiveBatch(batch: Batch): boolean {
  return batch.commands.some((c) => DESTRUCTIVE_COMMAND_KINDS.has(c.kind));
}

export function makeInsertBuiltinEffectCommand(
  trackId: string,
  pluginId: string,
  instanceId: string,
  at: number,
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.addEffect", { name: pluginId }),
    commands: [{ kind: "insert_effect", payload: { track: trackId, instance: instanceId, plugin_id: `builtin:${pluginId}`, at } }],
  };
}

export function makeInsertPluginCommand(
  trackId: string,
  pluginId: string,
  instanceId: string,
  at: number,
  pluginName?: string,
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.addPlugin", { name: pluginName || pluginId }),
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
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.addMidiTrackWithInstrument", { name, instrument: instrumentPluginId }),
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

/** Inserts the first instrument at slot 0, or replaces the existing instrument slot. */
export function makeInsertOrReplaceInstrumentCommand(
  track: TrackDetail,
  pluginId: string,
  instanceId: string,
  pluginName: string,
  catalog: PluginCatalogEntry[],
  t: TranslateFn = defaultT,
): Batch {
  const instrumentIndexes = track.effects.flatMap((effect, index) =>
    isInstrumentEffect(effect, catalog) ? [index] : [],
  );
  if (instrumentIndexes.length === 0) {
    return makeInsertPluginCommand(track.track_id, pluginId, instanceId, 0, pluginName, t);
  }

  let replacementInserted = false;
  const pluginIds = track.effects.flatMap((effect) => {
    if (!isInstrumentEffect(effect, catalog)) return [commandPluginId(effect)];
    if (replacementInserted) return [];
    replacementInserted = true;
    return [pluginId];
  });
  return {
    label: t("cmd.addPlugin", { name: pluginName || pluginId }),
    commands: [{ kind: "replace_plugin_chain", payload: { track: track.track_id, plugin_ids: pluginIds } }],
  };
}

export function canInsertCatalogPlugin(
  plugin: PluginCatalogEntry,
  selectedTrack: TrackDetail | null,
  tracks: TrackDetail[],
): boolean {
  if (!plugin.available || !plugin.enabled) return false;
  if (plugin.role === "instrument") return true;
  const target = selectedTrack ?? tracks[0] ?? null;
  if (!target) return false;
  return plugin.role !== "midi_effect" || target.kind === "midi";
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
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.addMidiTrackWithSynth", { name }),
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

export function makeSynthPresetCommand(
  effect: TrackDetail["effects"][number],
  preset: (typeof SYNTH_PRESETS)[number],
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.loadSynthPreset", { preset: preset.id }),
    commands: Object.entries(preset.values).map(([paramId, value]) => ({
      kind: "set_effect_param" as const,
      payload: { instance: effect.id, param_id: paramId, value },
    })),
  };
}

const PIANO_ROLL_TICK_STEP = 240_000;
const PIANO_ROLL_DEFAULT_LEN = 480_000;

export function makeAddNoteCommand(clipId: string, note: MidiNote, t: TranslateFn = defaultT): Batch {
  return {
    label: t("cmd.addMidiNote"),
    commands: [{ kind: "add_notes", payload: { clip: clipId, notes: [note] } }],
  };
}

export function makeDeleteNoteCommand(clipId: string, note: MidiNote, t: TranslateFn = defaultT): Batch {
  return {
    label: t("cmd.deleteMidiNoteSingle"),
    commands: [{ kind: "delete_notes", payload: { clip: clipId, notes: [note] } }],
  };
}

export function makeMoveNoteCommand(clipId: string, note: MidiNote, start: number, t: TranslateFn = defaultT): Batch {
  return {
    label: t("cmd.moveMidiNoteSingle"),
    commands: [{ kind: "move_notes", payload: { clip: clipId, from: [note], start } }],
  };
}

export function makeResizeNoteCommand(clipId: string, note: MidiNote, len: number, t: TranslateFn = defaultT): Batch {
  return {
    label: t("cmd.resizeMidiNoteSingle"),
    commands: [{ kind: "resize_notes", payload: { clip: clipId, from: [note], len } }],
  };
}

export function makeSetNoteVelocityCommand(
  clipId: string,
  note: MidiNote,
  velocity: number,
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.setMidiVelocity"),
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
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.quantizeMidiNotes"),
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
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.transposeMidiNotesBy", { semitones: `${semitones >= 0 ? "+" : ""}${semitones}` }),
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
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.humanizeMidiNotes"),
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
  t: TranslateFn = defaultT,
): Batch {
  return {
    label: t("cmd.legatoMidiNotes"),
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
        label: t("cmd.setClipGain"),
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
      label: edge === "start" ? t("cmd.setFadeIn") : t("cmd.setFadeOut"),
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
            label: t("cmd.setClipStretch"),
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
            onClick={() => onApplyBatch({ label: t("cmd.setClipPitch"), commands: [{ kind: "set_clip_pitch",
              payload: { clip: clip.clip_id, semitones: pitchSemitones } }] })}>
            {t("clip.applyPitch")}
          </button>
          <label>
            <input type="checkbox" checked={audioContent?.looped ?? false} disabled={busy}
              onChange={(event) => onApplyBatch({ label: t("cmd.setClipLoop"), commands: [{ kind: "set_clip_loop",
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
                    label: t("cmd.normalizeClip"),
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

export default function App({ skipProjectStart = false }: { skipProjectStart?: boolean } = {}) {
  const [ui, dispatch] = useReducer(reduceUiState, initialUiState);
  const timelineRef = useRef<TimelineRef | null>(null);
  const pendingTimelineSource = useRef<"ui" | "keyboard">("ui");
  const { t, setLanguage } = useI18n();
  const [appSettings, setAppSettings] = useState<AppSettings | null>(null);
  const appSettingsRef = useRef(appSettings);
  useEffect(() => { appSettingsRef.current = appSettings; }, [appSettings]);
  const [showProjectStart, setShowProjectStart] = useState(!skipProjectStart);
  const [loopEntries, setLoopEntries] = useState<LoopEntry[]>([]);
  const [aiPrompt, setAiPrompt] = useState("");
  const aiPromptRef = useRef<HTMLTextAreaElement>(null);
  const [aiAnnouncement, setAiAnnouncement] = useState("");
  const [chatMessages, setChatMessages] = useState<ChatMessage[]>([]);
  const chatViewportRef = useRef<HTMLDivElement | null>(null);
  const chatScrollRef = useRef({ follow: true, top: 0 });
  const [focusPartnerTarget, setFocusPartnerTarget] = useState<{ kind: "chat" | "draft"; id: string } | null>(null);
  useEffect(() => {
    const viewport = chatViewportRef.current;
    if (viewport && chatScrollRef.current.follow) viewport.scrollTop = viewport.scrollHeight;
  }, [chatMessages]);
  const [aiGenerating, setAiGenerating] = useState(false);
  const [aiStage, setAiStage] = useState<"routing" | "context_preparation" | "generation" | "validation">("routing");
  const [aiScopeMode, setAiScopeMode] = useState<AiScopeMode>("project");
  const [partnerFullScreen, setPartnerFullScreen] = useState(false);
  const [refiningDraftIds, setRefiningDraftIds] = useState<Set<string>>(() => new Set());
  const [previewingDraftIds, setPreviewingDraftIds] = useState<Set<string>>(() => new Set());
  const [partnerView, setPartnerView] = useState<"chat" | "proposals">("chat");
  useEffect(() => {
    if (!focusPartnerTarget) return;
    const targetView = focusPartnerTarget.kind === "draft" ? "proposals" : "chat";
    if (partnerView !== targetView) {
      setPartnerView(targetView);
      return;
    }
    const selector = focusPartnerTarget.kind === "draft"
      ? `[data-proposal-id="${focusPartnerTarget.id}"]`
      : `[data-chat-message-id="${focusPartnerTarget.id}"]`;
    window.requestAnimationFrame(() => {
      document.querySelector<HTMLElement>(selector)?.scrollIntoView({ behavior: "smooth", block: "center" });
      setFocusPartnerTarget(null);
    });
  }, [focusPartnerTarget, partnerView, ui.drafts]);
  const [aiElapsedSeconds, setAiElapsedSeconds] = useState(0);
  useEffect(() => {
    if (!aiGenerating) {
      setAiElapsedSeconds(0);
      return;
    }
    const startedAt = Date.now();
    const timer = window.setInterval(() => {
      setAiElapsedSeconds(Math.floor((Date.now() - startedAt) / 1000));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [aiGenerating]);
  const [aiError, setAiError] = useState<string | null>(null);
  const [showCloudConsentWarning, setShowCloudConsentWarning] = useState(false);
  const [pendingPromptForConsent, setPendingPromptForConsent] = useState<string | null>(null);
  const [pendingRefineForConsent, setPendingRefineForConsent] = useState<{ draft: Draft; routing: "replace" | "extend" | "adjust"; feedback: string } | null>(null);
  const [lastPrompt, setLastPrompt] = useState("");
  const aiRequestGateRef = useRef(new AiRequestGate());
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<{ request_id: string; delta: string }>("float://ai-text-delta", (event) => {
      const { request_id: requestId, delta } = event.payload;
      if (!aiRequestGateRef.current.isCurrent(requestId) || !delta) return;
      setChatMessages((messages) => messages.map((message) =>
        message.id === `assistant-${requestId}`
          ? { ...message, content: message.content + delta, streaming: true }
          : message,
      ));
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    });
    return () => { disposed = true; unlisten?.(); };
  }, []);
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<{ request_id: string; stage: "routing" | "context_preparation" | "generation" | "validation" }>("float://ai-progress", (event) => {
      const { request_id: requestId, stage } = event.payload;
      if (aiRequestGateRef.current.isCurrent(requestId)) setAiStage(stage);
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    });
    return () => { disposed = true; unlisten?.(); };
  }, []);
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
  useEffect(() => {
    const onScroll = (event: Event) => {
      if (event.target instanceof HTMLElement) revealTransientScrollbar(event.target);
    };
    document.addEventListener("scroll", onScroll, true);
    return () => document.removeEventListener("scroll", onScroll, true);
  }, []);

  const transport = ui.transport ?? ui.project?.transport;
  const isCaptureActive = Boolean(transport?.plugin_state_capture_active);
  const tracks = ui.project?.tracks ?? [];
  const pluginHealthAttentionTargets = tracks.flatMap((track) => track.effects.flatMap((effect, index) => {
    if (!effect.enabled) return [];
    const health = track.plugin_health.find((entry) => entry.instance_id === effect.id);
    if (!health || !canRetryPlugin(health.status)) return [];
    const status = health.status === "unavailable"
      ? t("plugin.healthUnavailable")
      : t("plugin.healthNotResponding");
    return [{ track, effect, index, status }];
  }));
  const currentTracks = useRef(tracks);
  currentTracks.current = tracks;
  const history = ui.project?.history ?? [];
  const priorHistory = ui.project?.prior_history ?? [];
  const backend = ui.backend ?? ui.project?.backend;
  const [mixDraft, setMixDraft] = useState<Record<string, Partial<{ gain: number; pan: number }>>>({});
  const [sendsDraft, setSendsDraft] = useState<Record<string, number>>({});
  const [pluginBusLayouts, setPluginBusLayouts] = useState<PluginBusLayout[]>([]);
  const layoutsRequest = useRef(0);
  const [layoutsLoading, setLayoutsLoading] = useState(false);
  const [layoutsError, setLayoutsError] = useState<string | null>(null);
  const [selectedClipIds, setSelectedClipIds] = useState<Set<string>>(() => new Set());
  const [lastSelectedClipId, setLastSelectedClipId] = useState<string | null>(null);
  // Snap defaults to the zoom-adaptive grid so drags land on musical positions;
  // the user's choice is remembered across sessions.
  const [snapMode, setSnapModeState] = useState<SnapMode>(() => {
    try {
      const saved = localStorage.getItem("float-snap-mode");
      if (saved && SNAP_MODES.includes(saved as SnapMode)) return saved as SnapMode;
    } catch { /* storage unavailable: fall back to the default */ }
    return "auto";
  });
  const setSnapMode = useCallback((mode: SnapMode) => {
    setSnapModeState(mode);
    try { localStorage.setItem("float-snap-mode", mode); } catch { /* best effort */ }
  }, []);
  const [previews, setPreviews] = useState<Record<string, ComparePreviewResult>>({});
  const [loudnessMatchedPreview, setLoudnessMatchedPreview] = useState(true);
  const [httpGrants, setHttpGrants] = useState<HttpGrant[]>([]);
  const [newHttpToken, setNewHttpToken] = useState<string | null>(null);
  const [semanticSummary, setSemanticSummary] = useState<DesktopSemanticSummary | null>(null);
  const [parameterMetadata, setParameterMetadata] = useState<ParameterMetadata[]>([]);
  const [pluginNames, setPluginNames] = useState<PluginCatalogEntry[]>([]);
  const [pluginCatalogScanActive, setPluginCatalogScanActive] = useState(false);
  const handlePluginCatalogChange = useCallback((catalog: PluginCatalogSnapshot) => {
    setPluginNames(catalog.plugins);
  }, []);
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
    document.querySelector<HTMLButtonElement>(".context-header .close-button")?.focus();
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
    return clampBottomHeight(saved ?? PIANO_ROLL_MIN_DOCK_HEIGHT, initialEditorHeight);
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

  const resizeStateRef = useRef({ browserOpen, browserWidth, contextWidth, isNarrow, bottomHeight });
  useEffect(() => {
    resizeStateRef.current = { browserOpen, browserWidth, contextWidth, isNarrow, bottomHeight };
  }, [browserOpen, browserWidth, contextWidth, isNarrow, bottomHeight]);

  useEffect(() => {
    const handlePointerMove = (e: PointerEvent) => {
      const { browserOpen: bOpen, browserWidth: bWidth, contextWidth: cWidth, isNarrow: narrow } = resizeStateRef.current;
      if (leftResizingRef.current) {
        const newWidth = calculateBrowserWidth(e.clientX, narrow ? 0 : cWidth, window.innerWidth);
        setBrowserWidth(newWidth);
        localStorage.setItem("float-browser-width", String(newWidth));
      } else if (rightResizingRef.current) {
        const newWidth = calculateContextWidth(e.clientX, (bOpen && !narrow) ? bWidth : 0, window.innerWidth);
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
  }, []);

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
  const [browserQuery, setBrowserQuery] = useState("");
  const [browserTab, setBrowserTab] = useState<"add" | "project" | "loops">("add");
  const browserSearchRef = useRef<HTMLInputElement | null>(null);
  const browserToggleRef = useRef<HTMLButtonElement | null>(null);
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
  const [bottomOpen, setBottomOpen] = useState(true);
  const bottomToggleRef = useRef<HTMLButtonElement>(null);
  const openBottomTab = useCallback((tab: "mixer" | "device" | "piano" | "clip") => {
    setBottomTab(tab);
    setBottomOpen(true);
  }, []);

  const pluginHealthAttentionRef = useRef<HTMLDetailsElement | null>(null);
  const pendingPluginHealthTargetRef = useRef<{ trackId: string; effectId: string } | null>(null);
  const pluginHealthCardsRef = useRef(new Map<string, HTMLElement>());
  const pluginHealthRetryButtonsRef = useRef(new Map<string, HTMLButtonElement>());

  const [effectBrowserOpen, setEffectBrowserOpen] = useState(false);
  useEffect(() => {
    if (bottomOpen) return;
    if (document.activeElement?.closest(".dock-content, .plugin-ux-picker")) bottomToggleRef.current?.focus();
    setEffectBrowserOpen(false);
  }, [bottomOpen]);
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
  const exportFocus = useModalFocus({ open: showExportDialog, onEscape: isExporting ? undefined : () => setShowExportDialog(false) });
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
  useEffect(() => {
    const active = new Set(tracks.map(track => track.track_id));
    for (const [key, preview] of trackPreviews.current) {
      if (!active.has(key.slice(0, key.lastIndexOf(":")))) {
        preview.dispose();
        trackPreviews.current.delete(key);
      }
    }
  }, [tracks]);
  useEffect(() => () => {
    for (const preview of trackPreviews.current.values()) preview.dispose();
    trackPreviews.current.clear();
  }, []);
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

  const layoutsProjectPath = ui.project?.project_path;
  const layoutsPluginComposition = useMemo(() => {
    if (!ui.project) return "";
    return ui.project.tracks
      .map((t) => {
        const effectsKey = t.effects
          .map((e, slot) => `${slot}:${e.id}:${e.plugin_id.backend}:${e.plugin_id.id}:${e.enabled}`)
          .join("|");
        const healthKey = (t.plugin_health ?? [])
          .map((h) => `${h.instance_id}:${h.status}`)
          .join("|");
        return `${t.track_id};eff=[${effectsKey}];health=[${healthKey}]`;
      })
      .join("||");
  }, [ui.project?.tracks]);
  const refreshPluginBusLayouts = useCallback(async () => {
    const request = ++layoutsRequest.current;
    if (layoutsProjectPath === undefined) {
      setPluginBusLayouts([]);
      setLayoutsLoading(false);
      setLayoutsError(null);
      return;
    }
    setLayoutsLoading(true);
    setLayoutsError(null);
    try {
      const layouts = await invoke<PluginBusLayout[]>("get_plugin_bus_layouts");
      if (request !== layoutsRequest.current) return;
      setPluginBusLayouts(layouts);
    } catch {
      if (request !== layoutsRequest.current) return;
      setPluginBusLayouts([]);
      setLayoutsError("unavailable");
    } finally {
      if (request === layoutsRequest.current) setLayoutsLoading(false);
    }
  }, [layoutsProjectPath, layoutsPluginComposition]);

  useEffect(() => {
    void refreshPluginBusLayouts();
    return () => { ++layoutsRequest.current; };
  }, [refreshPluginBusLayouts]);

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
  const resyncRef = useRef<ResyncCoordinator<{ revision: number; project: DesktopStateType; drafts?: Draft[] }> | null>(null);
  if (resyncRef.current === null) {
    resyncRef.current = new ResyncCoordinator<{ revision: number; project: DesktopStateType; drafts?: Draft[] }>(
      async () => {
        const [project, drafts] = await Promise.all([
          invoke<DesktopState>("query_state"),
          invoke<Draft[]>("list_drafts"),
        ]);
        return { revision: project.revision, project, drafts };
      },
      ({ project, drafts }) => {
        markProjectionApplied(project.revision);
        dispatch(drafts === undefined ? { type: "project", project } : { type: "loaded", project, drafts });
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
      undefined,
      undefined,
      ({ project }) => dispatch({ type: "runtime_snapshot", project }),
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
    const [semantic, parameters, catalog] = await Promise.all([
      invoke<DesktopSemanticSummary>("semantic_summary").catch(() => null),
      invoke<ParameterMetadata[]>("get_parameter_metadata").catch(() => null),
      invoke<PluginCatalogSnapshot>("get_plugin_catalog").catch(() => null),
    ]);
    if (semantic !== null) setSemanticSummary(semantic);
    if (parameters !== null) setParameterMetadata(parameters);
    if (catalog !== null && catalog.plugins) setPluginNames(catalog.plugins);
  }, []);

  useEffect(() => {
    if (!pluginCatalogScanActive) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const poll = async () => {
      const status = await invoke<PluginScanStatus>("get_plugin_scan_status").catch(() => null);
      if (cancelled) return;
      if (status?.phase === "scanning") {
        timer = setTimeout(() => void poll(), 800);
        return;
      }
      setPluginCatalogScanActive(false);
      await refreshExpensiveMetadata().catch(() => {});
    };
    timer = setTimeout(() => void poll(), 800);
    return () => {
      cancelled = true;
      if (timer !== null) clearTimeout(timer);
    };
  }, [pluginCatalogScanActive, refreshExpensiveMetadata]);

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
          const message =
            error instanceof Error && error.message === IMPORT_FAILED_MARKER ? t("importJob.failed")
            : error instanceof Error && error.message === IMPORT_CANCELLED_MARKER ? t("importJob.cancelled")
            : errorMessage(error);
          throw new Error(`${fileName}: ${message}`);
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
    (batch: Batch, source: "ui" | "keyboard" | "midi" | "ai" | "mcp" | "macro" = "ui", actionId?: string, baseRevision?: number) => {
      const command = isDestructiveBatch(batch) ? "confirm_destructive" : "apply_batch";
      return run(() => invoke(command, { batch, source, actionId, baseRevision }));
    },
    [run],
  );

  const [isSaving, setIsSaving] = useState(false);
  const [showSaveTemplate, setShowSaveTemplate] = useState(false);
  const [templateNotice, setTemplateNotice] = useState<string | null>(null);
  /** The project load notice the user dismissed; a different notice text shows again. */
  const [dismissedLoadNotice, setDismissedLoadNotice] = useState<string | null>(null);
  // Destructive edits are undoable, so they run immediately and offer Undo
  // instead of interrupting with a blocking confirmation dialog.
  const [renamingStripId, setRenamingStripId] = useState<string | null>(null);
  const { notice: undoNotice, show: showUndoNotice, dismiss: dismissUndoNotice, canUndo: undoNoticeCanUndo } = useUndoNotice(ui.project?.revision);
  const saveGateRef = useRef(false);
  const saveProject = useCallback(async () => {
    if (saveGateRef.current) return;
    saveGateRef.current = true;
    setIsSaving(true);
    try {
      await run(async () => {
        await invoke("save_project");
        const project = await invoke<DesktopStateType>("query_state");
        if (resyncRef.current) {
          resyncRef.current.applySnapshot(
            { revision: project.revision, project },
            { allowSameRevision: true },
          );
        } else {
          markProjectionApplied(project.revision);
          dispatch({ type: "project", project });
        }
      }, false);
    } finally {
      saveGateRef.current = false;
      setIsSaving(false);
    }
  }, [run]);

  const addAudioTrack = useCallback(async () => {
    const id = crypto.randomUUID();
    const name = `Audio ${tracks.length + 1}`;
    if (await applyBatch({ label: t("cmd.addAudioTrackNamed", { name }), commands: [{ kind: "add_track", payload: { id, kind: "audio", name } }] })) {
      setSelectedTrackId(id);
    }
  }, [applyBatch, tracks.length]);

  const startRecordingFromEmpty = useCallback(async () => {
    if (isCaptureActive) return;
    const id = crypto.randomUUID();
    const name = `Audio ${tracks.length + 1}`;
    const created = await applyBatch({
      label: t("cmd.addRecordingTrackNamed", { name }),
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
  }, [applyBatch, isCaptureActive, run, tracks.length, ui.project?.recording.count_in_bars]);

  // A layout profile is a workspace preset, not just a CSS width: switching to Mix brings the
  // mixer forward, Partner brings the AI dock forward, Compose restores the browser.
  const applyLayoutProfile = useCallback((profile: "compose" | "mix" | "partner") => {
    setLayoutProfile(profile);
    if (profile === "mix") {
      setBrowserOpen(false);
      openBottomTab("mixer");
      setContextOpen(false);
    } else if (profile === "partner") {
      setBrowserOpen(false);
      revealContextPanel("partner");
    } else {
      setBrowserOpen(true);
    }
  }, [revealContextPanel]);

  const addMidiTrack = useCallback(async (instrumentPluginId: string = "float.synth") => {
    const id = crypto.randomUUID();
    if (await applyBatch(makeAddMidiTrackWithInstrumentCommand(id, `MIDI ${tracks.length + 1}`, `builtin:${instrumentPluginId}`, crypto.randomUUID(), t))) {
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
      openBottomTab("piano");
    }
  }, [run]);

  const controlTransport = useCallback(async (action: "play" | "stop" | "seek") => {
    if ((action !== "stop" && isCaptureActive) || (action === "seek" && ui.project?.recording.recording)) {
      return;
    }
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
        plugin_state_capture_active?: boolean;
      }>("transport_control", {
        action: action === "seek" ? { action, sample: 0 } : { action },
      });
      dispatch({
        type: "transport_ack",
        playing: result.playing,
        positionSample: result.position_sample,
        loopEnabled: result.loop_enabled,
        loopStart: result.loop_start,
        loopEnd: result.loop_end,
        pluginStateCaptureActive: result.plugin_state_capture_active,
      });
      console.debug("transport latency", { action, invokeAckMs: performance.now() - started });
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    }
  }, [isCaptureActive, ui.project?.recording.recording]);

  const toggleLoop = useCallback(async (source: "ui" | "keyboard" = "ui") => {
    if (!transport) return;
    if (!transport.loop_enabled && transport.loop_start >= transport.loop_end) {
      dispatch({ type: "error", error: t("transport.loopRangeHint") });
      return;
    }
    void applyBatch({
      label: transport.loop_enabled ? t("cmd.disableLoop") : t("cmd.enableLoop"),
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

  const armTrack = useCallback(async (track: TrackDetail, source?: string | null) => {
    const current = ui.project?.recording;
    await invoke<RecordingStatus>("arm_recording", {
      track: current?.armed_track === track.track_id && source === undefined ? null : track.track_id,
      inputSource: source === undefined ? current?.input_source ?? null : source,
      countInBars: current?.count_in_bars ?? 0,
    });
    await refresh();
  }, [refresh, ui.project?.recording]);

  /** Track that Record would use: the armed track, or else the selected recordable track. */
  const recordTargetTrack = useMemo(() => {
    const armed = ui.project?.recording.armed_track;
    if (armed) return tracks.find(track => track.track_id === armed) ?? null;
    const selected = tracks.find(track => track.track_id === selectedTrackId);
    return selected && (selected.kind === "audio" || selected.kind === "midi") ? selected : null;
  }, [tracks, selectedTrackId, ui.project?.recording.armed_track]);

  const toggleRecording = useCallback(async () => {
    if (isCaptureActive && !ui.project?.recording.recording) return;
    if (!ui.project?.recording.recording && !ui.project?.recording.armed_track) {
      // Record with nothing armed: arm the selected track instead of failing,
      // so "select a track, press R" works like other DAWs.
      if (!recordTargetTrack) {
        dispatch({ type: "error", error: t("transport.recordNeedsArm") });
        return;
      }
      await run(async () => {
        await invoke<RecordingStatus>("arm_recording", {
          track: recordTargetTrack.track_id,
          inputSource: ui.project?.recording.input_source ?? null,
          countInBars: ui.project?.recording.count_in_bars ?? 0,
        });
        await invoke("start_recording");
      });
      return;
    }
    await run(() => invoke(ui.project?.recording.recording ? "stop_recording" : "start_recording"));
  }, [run, ui.project?.recording.recording, ui.project?.recording.armed_track, ui.project?.recording.input_source, ui.project?.recording.count_in_bars, isCaptureActive, recordTargetTrack, t]);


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
      appSettingsRef.current = next;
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

  const [openingPluginEditorId, setOpeningPluginEditorId] = useState<string | null>(null);

  const toggleEffectEnabled = useCallback(
    (track: TrackDetail, effect: TrackDetail["effects"][number]) => {
      void applyBatch({
        label: effect.enabled
          ? t("cmd.bypassEffectNamed", { effect: effect.plugin_id.id })
          : t("cmd.enableEffectNamed", { effect: effect.plugin_id.id }),
        commands: [
          {
            kind: "set_effect_enabled",
            payload: { instance: effect.id, enabled: !effect.enabled },
          },
        ],
      });
    },
    [applyBatch, t],
  );

  const handleOpenPluginEditor = useCallback(
    async (instanceId: string) => {
      if (openingPluginEditorId === instanceId) return;
      setOpeningPluginEditorId(instanceId);
      try {
        await invoke("open_plugin_editor", { instanceId });
      } catch (error) {
        console.error("Failed to open plugin editor:", error);
        dispatch({
          type: "error",
          error: t("pluginEditor.openFailed", { message: errorMessage(error) }),
        });
      } finally {
        setOpeningPluginEditorId(null);
      }
    },
    [dispatch, openingPluginEditorId, t],
  );

  const handleInsertPluginFromCatalog = useCallback(
    (plugin: PluginCatalogEntry) => {
      const currentSelectedTrack = tracks.find((track) => track.track_id === selectedTrackId) ?? null;
      if (!canInsertCatalogPlugin(plugin, currentSelectedTrack, tracks)) return;
      const instanceId = crypto.randomUUID();

      if (plugin.role === "instrument") {
        if (currentSelectedTrack && currentSelectedTrack.kind === "midi") {
          void applyBatch(
            makeInsertOrReplaceInstrumentCommand(
              currentSelectedTrack,
              plugin.id,
              instanceId,
              plugin.name,
              pluginNames,
              t,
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
              t,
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
              t,
            ),
          );
        }
      }
    },
    [selectedTrackId, tracks, applyBatch, pluginNames, t],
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
          if (message.payload.type === "save_status") {
            // Capture completion has its own sequence and may arrive before the
            // snapshot for its project revision. Reconcile even at the same revision.
            // The test-only frozen-delivery gate also suppresses this snapshot:
            // otherwise a save-status event would carry the full project snapshot
            // across the event-loss interval and invalidate the recovery test.
            if (!frontendDeliveryFrozen()) {
              void resyncRef.current!.requestResync("event");
            }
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
      await refreshExpensiveMetadata().catch(() => {});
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
    const handle = startAsyncPoll(
      async () => {
        await refresh();
      },
      {
        intervalMs: 250,
        enabled: true,
        onSuccess: () => {},
      },
    );
    return () => handle.stop();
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

  // Meter taps report actual output, including plugin previews and tails while stopped.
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
        enabled: true,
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
  }, []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest('[role="dialog"][aria-modal="true"]')) return;
      const editing = target?.matches("input:not([type='range']), textarea, select, [contenteditable='true']") ?? false;
      const isCmdOrCtrl = event.metaKey || event.ctrlKey;
      if (!event.isComposing && isPrimaryShortcut(event, "f")) {
        event.preventDefault();
        setBrowserOpen(true);
        window.requestAnimationFrame(() => browserSearchRef.current?.focus());
        return;
      }
      if (!event.isComposing && isPrimaryShortcut(event, "j")) {
        event.preventDefault();
        setBottomOpen(open => !open);
        return;
      }
      if (editing || event.isComposing) {
        if (event.key === "Escape") {
          setPaletteOpen(false);
          setShowShortcutsHelp(false);
          if (!isExporting) setShowExportDialog(false);
        }
        return;
      }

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

      if (isCmdOrCtrl && !event.shiftKey && event.key.toLowerCase() === "y") {
        event.preventDefault();
        void run(() => invoke("redo"));
        return;
      }

      if (isCmdOrCtrl && event.key === ",") {
        event.preventDefault();
        void openSettings();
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
          void applyBatch(makeSetTrackCommand(selectedTrack.track_id, { type: "mute", value: !selectedTrack.mute }, selectedTrack.name, t), "keyboard", "command.set_track_param", ui.project?.revision);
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

      if ((event.key === "0" || event.key === "Home") && !isCmdOrCtrl && !event.shiftKey) {
        event.preventDefault();
        void controlTransport("seek");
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
        // The library is a temporary overlay; Escape dismisses it even when
        // focus stayed on its toggle, matching the Assist/Details panel.
        if (browserOpen && !event.defaultPrevented) {
          setBrowserOpen(false);
          browserToggleRef.current?.focus();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [controlTransport, run, saveProject, ui.transport, ui.project?.transport, toggleRecording, selectedTrackId, tracks, applyBatch, toggleLoop, refresh, isExporting, isCaptureActive, openSettings, browserOpen]);

  const pendingDrafts = ui.drafts.filter((draft) => draft.status === "pending");
  const visiblePendingDrafts = useMemo(
    () => selectParallelProposalDrafts(pendingDrafts),
    [pendingDrafts],
  );
  const inactiveDrafts = ui.drafts.filter((draft) => draft.status !== "pending");

  const playPreview = useCallback(
    async (draftId: string, target: "base" | "proposed") => {
      const comparison = previews[draftId];
      const preview = comparison?.[target];
      if (!comparison || !preview) return;
      const payload = await invoke<ArrayBuffer | Uint8Array | number[]>("get_preview_audio", {
        draftId,
        target,
        range: preview.range,
      });
      const audio = decodePreviewPcm(payload);
      const context = new AudioContext({ sampleRate: ui.project?.sample_rate });
      const frames = Math.floor(audio.length / 2);
      const buffer = context.createBuffer(2, frames, ui.project?.sample_rate ?? 48_000);
      const left = buffer.getChannelData(0);
      const right = buffer.getChannelData(1);
      for (let frame = 0; frame < frames; frame += 1) {
        left[frame] = audio[frame * 2] ?? 0;
        right[frame] = audio[frame * 2 + 1] ?? 0;
      }
      const source = context.createBufferSource();
      source.buffer = buffer;
      const gain = context.createGain();
      if (loudnessMatchedPreview) {
        const baseLufs = comparison.base.analysis.loudness?.integrated_lufs;
        const proposedLufs = comparison.proposed.analysis.loudness?.integrated_lufs;
        const currentLufs = preview.analysis.loudness?.integrated_lufs;
        if (baseLufs != null && proposedLufs != null && currentLufs != null) {
          const targetLufs = Math.min(baseLufs, proposedLufs);
          gain.gain.value = 10 ** ((targetLufs - currentLufs) / 20);
        }
      }
      source.connect(gain);
      gain.connect(context.destination);
      source.addEventListener("ended", () => void context.close());
      source.start();
    },
    [loudnessMatchedPreview, previews, ui.project?.sample_rate],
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
      const applied = await applyBatch(makeSetTrackCommand(track.track_id, { type, value }, track.name, t));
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

  const commitSendGain = (
    source: string,
    destination: string,
    gain: number,
    enabled: boolean,
    pre_fader: boolean,
    source_output?: PluginBusPort | null,
    destination_input?: PluginBusPort | null,
  ) => {
    setSendsDraft(current => {
      const next = { ...current };
      delete next[`${source}:${destination}`];
      return next;
    });
    void applyBatch({
      label: t("cmd.setSendGain"),
      commands: [{
        kind: "upsert_send",
        payload: {
          source,
          destination,
          gain,
          enabled,
          pre_fader,
          source_output: source_output ?? null,
          destination_input: destination_input ?? null,
        },
      }],
    });
  };

  const cancelSendGain = (source: string, destination: string) => {
    setSendsDraft(current => {
      const next = { ...current };
      delete next[`${source}:${destination}`];
      return next;
    });
  };

  const toggleSendPreFader = (send: SendRoute) => {
    void applyBatch({
      label: t("cmd.toggleSendPreFader"),
      commands: [{
        kind: "upsert_send",
        payload: {
          source: send.source,
          destination: send.destination,
          gain: send.gain,
          enabled: send.enabled,
          pre_fader: !send.pre_fader,
          source_output: send.source_output ?? null,
          destination_input: send.destination_input ?? null,
        },
      }],
    });
  };

  const toggleSendEnabled = (send: SendRoute) => {
    void applyBatch({
      label: t("cmd.toggleSendEnable"),
      commands: [{
        kind: "upsert_send",
        payload: {
          source: send.source,
          destination: send.destination,
          gain: send.gain,
          enabled: !send.enabled,
          pre_fader: send.pre_fader,
          source_output: send.source_output ?? null,
          destination_input: send.destination_input ?? null,
        },
      }],
    });
  };

  const removeSendRoute = (send: SendRoute) => {
    void applyBatch({
      label: t("cmd.removeSend"),
      commands: [{
        kind: "remove_send",
        payload: {
          source: send.source,
          destination: send.destination,
        },
      }],
    });
  };

  const addSendRoute = (
    source: string,
    destination: string,
    destination_input?: PluginBusPort | null,
    source_output?: PluginBusPort | null,
  ) => {
    void applyBatch({
      label: t("cmd.addSend"),
      commands: [{
        kind: "upsert_send",
        payload: {
          source,
          destination,
          gain: 0,
          enabled: true,
          pre_fader: false,
          source_output: source_output ?? null,
          destination_input: destination_input ?? null,
        },
      }],
    });
  };

  const updateSendRoute = (
    send: SendRoute,
    newSourceOutput?: PluginBusPort | null,
    newDestinationInput?: PluginBusPort | null,
  ) => {
    void applyBatch({
      label: t("cmd.updateSendRoute"),
      commands: [{
        kind: "upsert_send",
        payload: {
          source: send.source,
          destination: send.destination,
          gain: send.gain,
          enabled: send.enabled,
          pre_fader: send.pre_fader,
          source_output: newSourceOutput !== undefined ? newSourceOutput : (send.source_output ?? null),
          destination_input: newDestinationInput !== undefined ? newDestinationInput : (send.destination_input ?? null),
        },
      }],
    });
  };


  const selectedTrack = tracks.find(track => track.track_id === selectedTrackId) ?? null;
  useEffect(() => {
    const target = pendingPluginHealthTargetRef.current;
    if (!target || bottomTab !== "device" || selectedTrack?.track_id !== target.trackId) return;
    const card = pluginHealthCardsRef.current.get(target.effectId);
    if (!card) return;
    pendingPluginHealthTargetRef.current = null;
    document.querySelector<HTMLElement>(".track-header.selected")?.scrollIntoView?.({ block: "center", inline: "nearest" });
    card.scrollIntoView?.({ behavior: "smooth", block: "nearest", inline: "nearest" });
    pluginHealthRetryButtonsRef.current.get(target.effectId)?.focus({ preventScroll: true });
  }, [bottomTab, selectedTrack?.track_id, selectedTrack?.effects]);
  const hasAiSelection = Boolean(selectedClip || selectedTrack);
  const effectiveAiScopeMode: AiScopeMode = aiScopeMode === "selection" && hasAiSelection ? "selection" : "project";
  const aiScope = resolveAiScope(effectiveAiScopeMode, {
    trackId: selectedClip?.track.track_id ?? selectedTrack?.track_id,
    clipId: selectedClip?.clip.clip_id,
  });
  const aiTargetTrack = aiScope.trackId ? tracks.find((track) => track.track_id === aiScope.trackId) ?? null : null;
  const aiTargetLabel = aiScope.clipId && selectedClip
    ? `${selectedClip.track.name} · clip ${selectedClip.clip.clip_id.slice(0, 8)}`
    : aiTargetTrack?.name ?? t("aiDock.projectTarget");

  const startBeatProject = async () => {
    setShowProjectStart(false);
    const trackId = crypto.randomUUID();
    // A beat starts on the drum kit rather than the synth.
    const created = await applyBatch(
      makeAddMidiTrackWithInstrumentCommand(trackId, "Beat", "builtin:float.drums", crypto.randomUUID(), t),
      "ui",
      "project.start_beat",
      ui.project?.revision,
    );
    if (created) await createMidiClip(trackId, 0);
  };

  const startGuidedTemplate = async () => {
    setShowProjectStart(false);
    const trackId = crypto.randomUUID();
    const created = await applyBatch(makeAddMidiTrackWithSynthCommand(trackId, t("projectStart.guideTrack"), crypto.randomUUID(), t), "ui", "project.start_guided", ui.project?.revision);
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

  const submitAiRefine = async (draft: Draft, routing: "replace" | "extend" | "adjust", feedback: string) => {
    const instruction = feedback.trim();
    const ai = appSettings?.ai;
    if (!instruction) return;
    if (!ai?.provider || !ai.model?.trim()) {
      setAiError(t("ai.errorModelRequired"));
      return;
    }
    if (ai.provider === "gemini" && !ai.cloud_consent) {
      setPendingRefineForConsent({ draft, routing, feedback: instruction });
      setShowCloudConsentWarning(true);
      return;
    }

    setRefiningDraftIds((current) => new Set(current).add(draft.draft_id));
    const succeeded = await run(async () => {
      const result = await invoke<{ draft_id: string }>("refine_ai_draft", {
        parentDraftId: draft.draft_id,
        routing,
        feedback: instruction,
        requestId: crypto.randomUUID(),
        provider: ai.provider,
        endpoint: ai.endpoint || null,
        model: ai.model,
      });
      await refreshDraftProjection();
      setChatMessages((messages) => [...messages, {
        id: `refine-${result.draft_id}`,
        role: "model",
        content: t("partner.refineCreated"),
        provider: ai.provider ?? undefined,
        scope: t("ai.scopeProject"),
        draftId: result.draft_id,
      }]);
      setRefineFeedback((current) => ({ ...current, [draft.draft_id]: "" }));
    }, false);
    setRefiningDraftIds((current) => {
      const next = new Set(current);
      next.delete(draft.draft_id);
      return next;
    });
    if (!succeeded) setAiError(t("partner.refineFailed"));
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
    if (pendingRefineForConsent) {
      void submitAiRefine(pendingRefineForConsent.draft, pendingRefineForConsent.routing, pendingRefineForConsent.feedback);
      setPendingRefineForConsent(null);
    }
  };

  const cancelActiveAiRequest = async () => {
    const requestId = aiRequestGateRef.current.cancel();
    setAiGenerating(false);
    setChatMessages((messages) => messages.flatMap((message) => {
      if (!message.streaming) return [message];
      return message.content ? [{ ...message, streaming: false }] : [];
    }));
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
    const scopeStr = aiScope.clipId && selectedClip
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
    if (aiPromptRef.current) aiPromptRef.current.style.height = "";
    setLastPrompt(prompt);
    chatScrollRef.current.follow = true;
    setAiGenerating(true);
    setAiStage("routing");
    setAiError(null);

    const reqId = crypto.randomUUID();
    if (!aiRequestGateRef.current.tryStart(reqId)) return;
    setChatMessages((messages) => [...messages, {
      id: `assistant-${reqId}`,
      role: "model",
      content: "",
      provider,
      scope: scopeStr,
      streaming: true,
    }]);

    try {
      const apiMessages = nextMessages.map((m) => ({
        role: m.role,
        content: m.content,
      }));

      interface ChatAiResult {
        response: { text: string; proposed_batch: any };
        draft_id?: string;
        base_revision?: number;
        route: AiRouteSummary;
        proposal_status: "not_requested" | "ready" | "needs_repair";
        validation_errors: { code: string; message: string }[];
        plan_artifacts: { stage: string; status: string; content: unknown }[];
      }

      const res = await invoke<ChatAiResult>("chat_ai", {
        requestId: reqId,
        provider,
        endpoint,
        model,
        messages: apiMessages,
        timeoutSeconds,
        scopeTrackId: aiScope.trackId,
        scopeClipId: aiScope.clipId,
      });

      if (!aiRequestGateRef.current.isCurrent(reqId)) return;

      const modelMsg: ChatMessage = {
        id: `assistant-${reqId}`,
        role: "model",
        content: res.response.text,
        provider,
        scope: scopeStr,
        draftId: res.draft_id,
        route: res.route,
        streaming: false,
        sourcePrompt: prompt,
        proposalStatus: res.proposal_status,
        validationErrors: res.validation_errors,
        planArtifacts: res.plan_artifacts,
      };

      setChatMessages((prev) => prev.map((message) => message.id === modelMsg.id ? modelMsg : message));
      if (res.draft_id) {
        await refreshDraftProjection();
      }
    } catch (err) {
      if (!aiRequestGateRef.current.isCurrent(reqId)) return;
      const errStr = String(err);
      let userFriendlyError = t("ai.errorUnexpected");
      if (errStr.includes("timeout") || errStr.includes("timed out")) {
        userFriendlyError = t("ai.errorTimeout");
      } else if (errStr.includes("HTTP error: status 429")) {
        userFriendlyError = t("ai.errorRateLimit");
      } else if (/HTTP error: status 5\d\d/.test(errStr)) {
        userFriendlyError = t("ai.errorServer");
      } else if (errStr.includes("invalid batch schema")) {
        userFriendlyError = t("ai.errorSchema");
      } else if (errStr.includes("cancelled")) {
        userFriendlyError = t("ai.errorCancelled");
      } else {
        // Provider-supplied detail (e.g. LM Studio's "Invalid model identifier")
        // is the only actionable part of most failures, so keep enough of it.
        userFriendlyError = t("ai.errorRequest", { message: errStr.substring(0, 300) });
      }
      setAiError(userFriendlyError);
      setChatMessages((messages) => messages.flatMap((message) => {
        if (message.id !== `assistant-${reqId}`) return [message];
        return message.content ? [{ ...message, streaming: false }] : [];
      }));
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
  const builtinEffects = builtinEffectBrowserEntries(t);
  const builtinInstruments = builtinInstrumentBrowserEntries(t);
  type PaletteGroup = "transport" | "edit" | "view" | "app" | "partner";
  const paletteItem = (group: PaletteGroup, labelKey: MessageKey, icon: IconName, action: () => void, options: { shortcut?: string; disabled?: boolean; label?: string } = {}) => ({
    group, label: options.label ?? t(labelKey), keywords: defaultT(labelKey), icon, action, shortcut: options.shortcut, disabled: options.disabled,
  });
  const isPlaying = (transport ?? ui.project?.transport)?.playing ?? false;
  const paletteCommands = [
    paletteItem("transport", isPlaying ? "transport.stop" : "transport.play", isPlaying ? "stop" : "play", () => void controlTransport(isPlaying ? "stop" : "play"), { shortcut: shortcutHint("play") }),
    paletteItem("transport", "transport.record", "record", () => void toggleRecording(), { shortcut: shortcutHint("record"), disabled: !ui.project?.recording.recording && !recordTargetTrack }),
    paletteItem("transport", "transport.returnToStart", "start", () => void controlTransport("seek"), { shortcut: shortcutHint("home") }),
    paletteItem("transport", "transport.loop", "loop", () => void toggleLoop(), { shortcut: shortcutHint("loop") }),
    paletteItem("transport", "transport.metronome", "metronome", () => void toggleMetronome()),
    paletteItem("edit", "transport.undo", "undo", () => void run(() => invoke("undo")), { shortcut: shortcutHint("undo"), disabled: !ui.project?.can_undo }),
    paletteItem("edit", "transport.redo", "redo", () => void run(() => invoke("redo")), { shortcut: shortcutHint("redo"), disabled: !ui.project?.can_redo }),
    paletteItem("edit", "shortcuts.split", "cut", () => timelineRef.current?.split(), { shortcut: shortcutHint("split"), disabled: selectedClipIds.size === 0 }),
    paletteItem("edit", "shortcuts.duplicate", "copy", () => timelineRef.current?.duplicate(), { shortcut: shortcutHint("duplicate"), disabled: selectedClipIds.size === 0 }),
    paletteItem("edit", "shortcuts.delete", "delete", () => timelineRef.current?.remove(), { shortcut: shortcutHint("delete"), disabled: selectedClipIds.size === 0 }),
    paletteItem("edit", "cmd.importAudio", "importFile", () => void chooseAndImportAudio()),
    paletteItem("edit", "cmd.addAudioTrack", "audio", () => void addAudioTrack()),
    paletteItem("edit", "cmd.addMidiTrackAction", "instrument", () => void addMidiTrack()),
    ...(selectedTrack?.kind === "midi" ? [paletteItem("edit", "cmd.createMidiClip", "instrument", () => void createMidiClip(selectedTrack.track_id, transport?.position_sample ?? 0))] : []),
    paletteItem("view", "shortcuts.fit", "expand", () => timelineRef.current?.fit(), { shortcut: shortcutHint("fit") }),
    paletteItem("view", "shortcuts.toggleEditor", "collapse", () => setBottomOpen(open => !open), { shortcut: shortcutHint("editor") }),
    paletteItem("view", browserOpen ? "cmd.hideLibraryBrowser" : "cmd.showLibraryBrowser", "sidebar", () => setBrowserOpen(!browserOpen), { shortcut: shortcutHint("browser") }),
    paletteItem("view", "shortcuts.title", "keyboard", () => setShowShortcutsHelp(true), { shortcut: shortcutHint("help") }),
    paletteItem("app", "cmd.saveProject", "save", () => void saveProject(), { shortcut: shortcutHint("save") }),
    paletteItem("app", "app.saveAsTemplate", "template", () => setShowSaveTemplate(true)),
    paletteItem("app", "transport.exportWav", "exportFile", () => setShowExportDialog(true)),
    paletteItem("app", "app.settings", "settings", () => void openSettings(), { shortcut: shortcutHint("settings") }),
    paletteItem("partner", "cmd.askPartnerAboutSelection", "partner", () => revealContextPanel("partner")),
  ];
  const paletteGroupLabel = (group: PaletteGroup): string => ({
    transport: t("shortcuts.groupTransport"),
    edit: t("shortcuts.groupEdit"),
    view: t("shortcuts.groupView"),
    app: t("shortcuts.groupApp"),
    partner: t("palette.partnerRequestMeta"),
  })[group];
  const renameTrack = (track: TrackDetail, name: string) => void applyBatch({ label: t("cmd.renameTrackNamed", { track: track.name }), commands: [{ kind: "rename_track", payload: { track: track.track_id, name } }] });

  const commitEffectParam = (
    effect: TrackDetail["effects"][number],
    paramId: string,
    value: number,
  ): Promise<boolean> => {
    return applyBatch(makeSetEffectParamCommand(effect, paramId, value, t));
  };

  if (!ui.project) {
    return (
      <main className="loading">
        <h1>Float DAW</h1>
        <p>{ui.error ?? t("app.openingProject")}</p>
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
  const detailVisible = bottomOpen && (bottomTab === "mixer" ? tracks.length > 0 : bottomTab === "device" ? !!selectedTrack : !!selectedClip);

  return (
    <main
      className={`app-shell song-map-shell detail-${bottomOpen ? bottomTab : "hidden"} profile-${layoutProfile}${contextOpen ? " context-open" : " context-closed"}${browserOpen ? " browser-open" : " browser-closed"}${partnerFullScreen ? " partner-fullscreen" : ""}`}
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
          onClose={() => setShowProjectStart(false)}
          onGuidedTemplate={() => void startGuidedTemplate()}
        />
      )}
      <aside className="browser-pane" aria-label={t("browser.title")} onKeyDown={event => {
        if (event.key !== "Escape" || event.defaultPrevented || !event.currentTarget.contains(event.target as Node)) return;
        event.preventDefault();
        event.stopPropagation();
        setBrowserOpen(false);
        browserToggleRef.current?.focus();
      }}>
        <div className="pane-header">
          <div className="pane-title">
            <span className="eyebrow">{t("browser.library")}</span>
            <h2>{t("browser.title")}</h2>
          </div>
          <CloseButton className="pane-close-btn" label={t("browser.close")} onClick={() => { setBrowserOpen(false); browserToggleRef.current?.focus(); }} />
          <label className="search-field">
            <Icon name="search" />
            <input
              ref={browserSearchRef}
              type="search"
              aria-label={t("browser.searchPlaceholder")}
              value={browserQuery}
              onChange={(event) => setBrowserQuery(event.target.value)}
              placeholder={t("browser.searchPlaceholder")}
            />
            {browserQuery ? <button type="button" className="browser-search-clear" aria-label={t("plugins.clearSearch")} onClick={() => { setBrowserQuery(""); browserSearchRef.current?.focus(); }}><Icon name="close" size={14} /></button> : <kbd>{primaryShortcutLabel("F")}</kbd>}
          </label>
        </div>
        <nav className="browser-tabs" role="tablist" aria-label={t("browser.categoriesAriaLabel")} onKeyDown={(event) => {
          if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
          event.preventDefault();
          event.stopPropagation();
          const tabs = ["add", "project", "loops"] as const;
          const current = tabs.indexOf(browserTab);
          const next = tabs[(current + (event.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length];
          setBrowserTab(next);
          event.currentTarget.querySelectorAll<HTMLButtonElement>("[role=tab]")[tabs.indexOf(next)]?.focus();
        }}>
          {([
            ["add", t("browser.add")],
            ["project", t("browser.tabProject")],
            ["loops", t("browser.loops")],
          ] as const).map(([tab, label]) => (
            <button id={`browser-tab-${tab}`} aria-controls="browser-results" key={tab} type="button" role="tab" aria-selected={browserTab === tab} tabIndex={browserTab === tab ? 0 : -1}
              className={browserTab === tab ? "active" : ""} onClick={() => setBrowserTab(tab)}>{label}</button>
          ))}
        </nav>
        <div id="browser-results" className="browser-tree" role="tabpanel" aria-labelledby={`browser-tab-${browserTab}`} aria-label={browserTab === "add" ? t("browser.add") : browserTab === "project" ? t("browser.tabProject") : t("browser.loops")}>
          {browserTab === "add" && <>
          <p className="tree-label">{t("browser.addToProject")}</p>
          <div className="add-surface" aria-label={t("browser.addToProject")}>
            <button onClick={() => void startRecordingFromEmpty()}><Icon name="record" /><strong>{t("browser.record")}</strong></button>
            <button onClick={() => void chooseAndImportAudio()}><Icon name="fileAudio" /><strong>{t("browser.file")}</strong></button>
            <InstrumentCatalogPicker
              ariaLabel={t("device.instrumentBrowser")}
              builtinEntries={builtinInstruments}
              catalog={pluginNames}
              trigger={<><Icon name="instrument" /><strong>{t("browser.instrument")}</strong></>}
              onInsert={handleInsertPluginFromCatalog}
            />
            <button onClick={() => setBrowserTab("loops")}><Icon name="loop" /><strong>{t("browser.loops")}</strong></button>
          </div>
          <BrowserPluginResults
            catalog={pluginNames}
            query={browserQuery}
            canInsert={(plugin) => canInsertCatalogPlugin(plugin, selectedTrack, tracks)}
            onInsert={handleInsertPluginFromCatalog}
          />
          {normalizedBrowserQuery && filterCatalogPlugins(pluginNames, browserQuery).length === 0 && <p className="browser-empty-state" role="status">{t("browser.noMatches")}</p>}
          </>}
          {browserTab === "loops" && <>
            <p className="tree-label">{t("browser.loopLibrary")}</p>
            {loopEntries.length > 0 && <button className="browser-folder-add" disabled={ui.busy} onClick={() => void addLoopFolder()}><Icon name="folderOpen" />{t("browser.chooseLoopFolder")}</button>}
            <LoopLibrary
              entries={loopEntries}
              query={browserQuery}
              playingPreview={playingPreview}
              onChooseFolder={() => void addLoopFolder()}
              onPreview={(path) => void playFilePreview(path)}
              onImport={(path) => void importFiles([path], selectedTrack?.kind === "audio" ? selectedTrack.track_id : null, transport?.position_sample ?? 0)}
            />
          </>}
          {browserTab === "project" && <>
          <p className="tree-label">{t("browser.projectTracks")}</p>
          {filteredTracks.length === 0 ? <p className="browser-empty-state" role="status">{t(normalizedBrowserQuery ? "browser.noMatches" : "browser.noTracks")}</p> : filteredTracks.map((track, index) => (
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
                  {t("app.importToTrack")}
                </button>
              </div>
            )}
          </div>
          </>}
        </div>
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
            <div className="brand-row"><h1>Float</h1><span role="status" title={isCaptureActive ? t("topbar.pluginStateCapturingHelp") : ui.project.plugin_state_capture_incomplete ? t("topbar.pluginStateIncompleteHelp") : ui.project.plugin_state_capture_deferred ? t("topbar.pluginStatePendingHelp") : undefined} className={`project-state${ui.project.has_unsaved_changes || ui.project.plugin_state_capture_incomplete || ui.project.plugin_state_capture_deferred ? " project-state-unsaved" : ""}`}>{isSaving || isCaptureActive ? t("app.saving") : ui.project.plugin_state_capture_incomplete ? t("topbar.pluginStateIncomplete") : ui.project.plugin_state_capture_deferred ? t("topbar.pluginStatePending") : ui.project.has_unsaved_changes ? t("topbar.unsaved") : t("topbar.saved")}</span></div>
          </div>
          <div className="topbar-actions">
            <button ref={browserToggleRef} className="library-toggle" title={t("browser.title")} aria-expanded={browserOpen} onClick={() => { setBrowserOpen(!browserOpen); setContextOpen(false); }}><Icon name="sidebar" /><span className="sr-only">{t("browser.title")}</span></button>
            <button className="assist-toggle" title={t("song.assist")} aria-expanded={contextOpen && contextTab === "partner"} onClick={() => contextOpen && contextTab === "partner" ? closeContext() : revealContextPanel("partner")}><Icon name="partner" /><span className="sr-only">{t("song.assist")}</span></button>
            <button className="details-toggle" title={t("song.details")} aria-label={t("song.details")} aria-expanded={contextOpen && contextTab === "inspector"} onClick={() => contextOpen && contextTab === "inspector" ? closeContext() : revealContextPanel("inspector")}><Icon name="mix" /></button>
            <button
              disabled={ui.busy || !!importActivity}
              onClick={() => void chooseAndImportAudio()}
              title={t("app.import")}
            >
              <Icon name="importFile" /><span className="sr-only">{t("app.import")}</span>
            </button>
            <button
              disabled={ui.busy}
              onClick={() => void saveProject()}
              className="save-project-button" aria-busy={isSaving} title={`${t("app.save")} (${shortcutHint("save")})`}
            >
              <Icon name="save" /><span className="sr-only">{t("app.save")}</span>
            </button>
            <button
              disabled={ui.busy || isSaving}
              onClick={() => setShowSaveTemplate(true)}
              className="save-template-button"
              title={t("app.saveAsTemplate")}
            >
              <Icon name="template" /><span className="sr-only">{t("app.saveAsTemplate")}</span>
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
            <button className="transport-start" disabled={isCaptureActive || ui.project.recording.recording}
              title={`${t("transport.returnToStart")} (${shortcutHint("home")})`} onClick={() => void controlTransport("seek")}>
              <Icon name="start" /><span className="sr-only">{t("transport.returnToStart")}</span>
            </button>
            <button
              className={`transport-play${transport?.playing ? " active" : ""}`}
              disabled={isCaptureActive}
              aria-pressed={transport?.playing ?? false}
              title={isCaptureActive ? t("transport.disabledWhileSaving") : `${t("transport.play")} (${shortcutHint("play")})`}
              aria-describedby={isCaptureActive ? "transport-capture-status" : undefined}
              onClick={() =>
                void controlTransport("play")
              }
            >
              <Icon name="play" /><span className="sr-only">{t("transport.play")}</span>
            </button>
            <button
              className="transport-stop"
              title={`${t("transport.stop")} (${shortcutHint("play")})`}
              onClick={() =>
                void controlTransport("stop")
              }
            >
              <Icon name="stop" /><span className="sr-only">{t("transport.stop")}</span>
            </button>
            <button
              className={`transport-record recording${ui.project.recording.recording ? " active" : ""}`}
              disabled={(!ui.project.recording.recording && !recordTargetTrack) || ui.busy || isCaptureActive}
              onClick={() => void toggleRecording()}
              aria-pressed={ui.project.recording.recording}
              title={isCaptureActive ? t("transport.disabledWhileSaving") : !ui.project.recording.recording && !recordTargetTrack ? t("transport.recordNeedsArm") : `${t("transport.record")} (${shortcutHint("record")})`}
              aria-describedby={isCaptureActive ? "transport-capture-status" : undefined}
            >
              <Icon name="record" /><span className="sr-only">{t("transport.record")}</span>
            </button>
            {isCaptureActive && (
              <span id="transport-capture-status" className="sr-only">
                {t("transport.disabledWhileSaving")}
              </span>
            )}
          </div>
          <div className="transport-group transport-position">
            <strong>{Math.floor((transport?.position_sample ?? 0) / ui.project.sample_rate / 60)}:{String(Math.floor((transport?.position_sample ?? 0) / ui.project.sample_rate) % 60).padStart(2, "0")}</strong>
            <span title={t("transport.musicalPosition")}>
              {transport?.musical.bar ?? 1}.{transport?.musical.beat ?? 1}.{formatMusicalTick(transport?.musical.tick ?? 0)}
            </span>
          </div>
          <button className={`transport-loop${transport?.loop_enabled ? " active" : ""}`}
            disabled={ui.busy || isCaptureActive} onClick={() => void toggleLoop()}
            aria-pressed={transport?.loop_enabled ?? false}
            title={`${t("transport.loop")} (${shortcutHint("loop")})${(transport?.loop_end ?? 0) <= (transport?.loop_start ?? 0) ? ` · ${t("transport.loopRangeHint")}` : ""}`}>
            <Icon name="loop" /><span className="sr-only">{t("transport.loop")}</span>
          </button>
          <TransportOptions label={t("song.tools")}>
          <div className="transport-options-popover">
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

          </div></TransportOptions>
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
                event.currentTarget.blur();
              }}
              onBlur={(event) => {
                const bpm = Number(event.currentTarget.value);
                if (!Number.isFinite(bpm) || bpm < 20 || bpm > 400) {
                  event.currentTarget.value = String(ui.project?.tempo_bpm ?? 120);
                  dispatch({ type: "error", error: t("transport.invalidTempo") });
                } else if (bpm !== ui.project?.tempo_bpm) {
                  const input = event.currentTarget;
                  void applyBatch({
                    label: t("cmd.setTempoBpm", { bpm }),
                    commands: [{ kind: "set_tempo", payload: { bpm, at: null } }],
                  }).then(applied => { if (!applied) input.value = String(ui.project?.tempo_bpm ?? 120); });
                }
              }}
            />
            {t("transport.tempo")}
          </label>
          <span className="spacer" />
          <div className="transport-group transport-actions">
            <button
              onClick={() => setShowExportDialog(true)}
              title={t("transport.exportWav")}
            >
              <Icon name="exportFile" /><span className="sr-only">{t("transport.exportWav")}</span>
            </button>
            <button
              className="transport-icon-button"
              disabled={!ui.project.can_undo || ui.busy}
              title={`${t("transport.undo")} (${shortcutHint("undo")})`}
              onClick={() => void run(() => invoke("undo"))}
            >
              <Icon name="undo" /><span className="sr-only">{t("transport.undo")}</span>
            </button>
            <button
              className="transport-icon-button"
              disabled={!ui.project.can_redo || ui.busy}
              title={`${t("transport.redo")} (${shortcutHint("redo")})`}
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
          <TempoMapEditor
            changes={ui.project.tempo_changes}
            busy={ui.busy}
            currentBpm={ui.project.tempo_bpm}
            t={t}
            onAdd={(beat, bpm) => void applyBatch({
              label: t("cmd.addTempoBpm", { bpm }),
              commands: [{ kind: "add_tempo_change", payload: { id: crypto.randomUUID(), position: Math.round(beat * 960_000), bpm } }],
            })}
            onSetBpm={(id, bpm) => void applyBatch({
              label: t("cmd.setTempoBpm", { bpm }),
              commands: [{ kind: "set_tempo_change_bpm", payload: { id, bpm } }],
            })}
            onMove={(id, beat) => void applyBatch({
              label: t("cmd.moveTempoChange"),
              commands: [{ kind: "move_tempo_change", payload: { id, position: Math.round(beat * 960_000) } }],
            })}
            onDelete={id => void applyBatch({
              label: t("cmd.deleteTempoChange"),
              commands: [{ kind: "delete_tempo_change", payload: { id } }],
            })}
          />
        </details>

        <SongOverview project={ui.project} selectedId={visibleSectionId} onSelect={selectSection} />

        <section className="timeline-section">
          <SectionNavigator project={ui.project} selectedId={visibleSectionId} onSelect={selectSection} busy={ui.busy}
            onAdd={name => applyBatch({ label: t("cmd.addSectionNamed", { name }), commands: [{ kind: "add_marker", payload: { marker_id: crypto.randomUUID(), name, position: { type: "absolute", start: transport?.position_sample ?? 0 } } }] })} />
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
                  onToggle={type => void applyBatch(makeSetTrackCommand(track.track_id, { type, value: !track[type] } as TrackParamValue, track.name, t))}
                  onRename={name => renameTrack(track, name)}
                  onDelete={() => {
                    void run(() => invoke("confirm_destructive", { batch: { label: t("cmd.deleteTrackNamed", { track: track.name }), commands: [{ kind: "delete_track", payload: { track: track.track_id } }] }, source: "ui", actionId: "command.delete_track", baseRevision: ui.project?.revision }))
                      .then(applied => { if (applied) showUndoNotice(t("notice.trackDeleted", { name: track.name })); });
                  }}
                  onReorder={(sourceTrackId, toIndex) => {
                    const sourceTrack = ui.project?.tracks.find(candidate => candidate.track_id === sourceTrackId);
                    if (!sourceTrack) return;
                    void applyBatch({ label: t("cmd.reorderTrackNamed", { track: sourceTrack.name }), commands: [{ kind: "reorder_track", payload: { track: sourceTrackId, to_index: toIndex } }] });
                  }}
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
                  onAddAutomationLane={(target, defaultValue) => {
                    const commandTarget = automationTargetDetails(target, parameterMetadata).commandTarget;
                    void applyBatch({
                      label: t("cmd.addAutomationLane"),
                      commands: [
                        {
                          kind: "add_automation_point",
                          payload: {
                            target: commandTarget,
                            at: { type: "musical", start: 0 },
                            value: defaultValue,
                          },
                        },
                      ],
                    });
                  }}
                  onClearAutomation={(instanceId, paramId) => {
                    void applyBatch({
                      label: t("cmd.clearAutomation"),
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
                  const source = pendingTimelineSource.current;
                  pendingTimelineSource.current = "ui";
                  const count = batch.commands.filter((c) => c.kind === "delete_clip").length;
                  void run(() => invoke("confirm_destructive", { batch, source, actionId: "command.delete_clip", baseRevision: ui.project?.revision }))
                    .then(applied => { if (applied) showUndoNotice(t("notice.clipsDeleted", { count })); });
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
          aria-label={t("layout.resizerMixerEditor")}
          className="resizer-bottom"
          hidden={!detailVisible}
          onPointerDown={handleBottomPointerDown}
          onPointerUp={handleBottomPointerUpOrCancel}
          onPointerCancel={handleBottomPointerUpOrCancel}
          tabIndex={0}
          onKeyDown={handleBottomKeyDown}
          onDoubleClick={() => {
            // Toggle between a compact dock and a tall editing dock.
            const editorHeight = document.querySelector(".editor-pane")?.getBoundingClientRect().height ?? windowHeight;
            const tall = clampBottomHeight(Math.round(editorHeight * 0.6), editorHeight);
            const next = bottomHeight >= tall - 8 ? clampBottomHeight(PIANO_ROLL_MIN_DOCK_HEIGHT, editorHeight) : tall;
            setBottomHeight(next);
            localStorage.setItem("float-bottom-height", String(next));
          }}
          title={t("layout.resizerHint")}
        />

        <section className={`bottom-dock${detailVisible ? "" : " detail-empty"}`} style={{ flex: `0 1 ${detailVisible ? bottomHeight : 40}px`, height: `${detailVisible ? bottomHeight : 40}px` }}>
          <div className="dock-header">
            <nav className="deck-tabs" role="tablist" aria-label={t("layout.editorDetailPanels")}>
              {(["mixer", "device", "piano", "clip"] as const).map(tab => <button role="tab" aria-selected={bottomOpen && bottomTab === tab} aria-controls="bottom-editor-content" key={tab} className={bottomOpen && bottomTab === tab ? "active" : ""} onClick={() => openBottomTab(tab)}>{{ mixer: t("tabs.mixer"), device: t("tabs.device"), piano: t("tabs.piano"), clip: t("tabs.clip") }[tab]}</button>)}
            </nav>
            <button ref={bottomToggleRef} className="dock-toggle" aria-controls="bottom-editor-content" aria-expanded={bottomOpen} aria-label={t(bottomOpen ? "layout.hideEditor" : "layout.showEditor")} title={`${t(bottomOpen ? "layout.hideEditor" : "layout.showEditor")} (⌘/Ctrl+J)`} onClick={() => setBottomOpen(open => !open)}><Icon name={bottomOpen ? "arrowDown" : "arrowUp"} /></button>
          </div>
          <div id="bottom-editor-content" className="dock-content" hidden={!bottomOpen}>
          {bottomTab === "clip" && selectedClip && <div className="selection-toolbar"><div><Icon name={selectedClip.clip.content.type === "audio" ? "audio" : "instrument"} /><strong>{selectedClip.track.name}</strong><small>{selectedClip.clip.content.type === "audio" ? t("clip.title") : t("tabs.piano")}</small></div>
            <button disabled={ui.busy} onClick={() => timelineRef.current?.split()}>{t("timeline.menuSplit")}</button>
            <button disabled={ui.busy} onClick={() => timelineRef.current?.duplicate()}>{t("timeline.menuDuplicate")}</button>
          </div>}
          {bottomTab === "mixer" && <div className="mixer-strips">
            {[...tracks].sort((a,b) => Number(a.kind === "master" || a.kind === "bus") - Number(b.kind === "master" || b.kind === "bus")).map((track, index) => <article key={track.track_id} className={`channel-strip${track.kind === "master" ? " master-strip" : ""}${selectedTrackId === track.track_id ? " selected" : ""}`} style={{ borderTopColor: trackColor(index) }} onClick={() => {
              setSelectedTrackId(track.track_id);
              setSelectedClipIds(new Set());
              setLastSelectedClipId(null);
            }}>
              {renamingStripId === track.track_id
                ? <input className="strip-rename" aria-label={t("track.promptName")} defaultValue={track.name} autoFocus
                    onClick={event => event.stopPropagation()}
                    onKeyDown={event => {
                      if (event.key === "Enter") event.currentTarget.blur();
                      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); setRenamingStripId(null); }
                    }}
                    onBlur={event => {
                      const name = event.currentTarget.value.trim();
                      setRenamingStripId(null);
                      if (name && name !== track.name) renameTrack(track, name);
                    }} />
                : <strong title={t("mixer.renameHint")} onDoubleClick={() => setRenamingStripId(track.track_id)}>{track.name}</strong>}<small>{track.kind}</small>
              <ChannelStripInserts
                track={track}
                getEffectDisplayName={(effect) => getEffectDisplayName(effect, pluginNames, t)}
                openingPluginEditorId={openingPluginEditorId}
                onOpenEditor={(trackId, effectId) => {
                  setSelectedTrackId(trackId);
                  void handleOpenPluginEditor(effectId);
                }}
                onToggleBypass={(tTrack, eEffect) => toggleEffectEnabled(tTrack, eEffect)}
                onAddEffect={(trackId) => {
                  setSelectedTrackId(trackId);
                  openBottomTab("device");
                  setEffectBrowserOpen(true);
                }}
              />
              <Knob value={pendingMix[track.track_id]?.pan ?? track.pan} min={-1} max={1} defaultValue={0} centerSnap label={t("track.panLabel")} format={formatPan} onChange={pan => previewMix(track, "pan", pan)} onCommit={value => commitMix(track, "pan", value)} onCancel={() => cancelMix(track, "pan")} />
              <div className="channel-fader">
                <Fader value={pendingMix[track.track_id]?.gain ?? track.gain_db} onChange={gain => previewMix(track, "volume", gain)} onCommit={value => commitMix(track, "volume", value)} onCancel={() => cancelMix(track, "volume")} />
                <PeakMeter trackId={track.track_id} />
                {track.kind === "master" && (
                  <div className="master-extra-meters">
                    <MasterMeter />
                    <SpectrumAnalyzer width={140} height={80} />
                  </div>
                )}
              </div>
              <div className="channel-buttons"><button disabled={ui.busy} aria-label={`${track.name}, ${t("contextInspector.track.muteLabel")}`} aria-pressed={track.mute} className={track.mute ? "active" : ""} onClick={() => void applyBatch(makeSetTrackCommand(track.track_id, { type: "mute", value: !track.mute }, track.name, t))}>M</button><button disabled={ui.busy} aria-label={`${track.name}, ${t("contextInspector.track.soloLabel")}`} aria-pressed={track.solo} className={track.solo ? "active" : ""} onClick={() => void applyBatch(makeSetTrackCommand(track.track_id, { type: "solo", value: !track.solo }, track.name, t))}>S</button></div>
              {track.kind !== "master" && (
                <details className="mixer-routing" onClick={event => event.stopPropagation()}>
                <summary>{t("track.sends")}</summary>
                <TrackSends
                  track={track}
                  tracks={tracks}
                  sends={ui.project?.sends || []}
                  sendsDraft={sendsDraft}
                  layouts={pluginBusLayouts}
                  layoutsLoading={layoutsLoading}
                  layoutsError={layoutsError}
                  onRefreshLayouts={refreshPluginBusLayouts}
                  variant="mixer"
                  onPreviewGain={previewSendGain}
                  onCommitGain={commitSendGain}
                  onCancelGain={cancelSendGain}
                  onTogglePreFader={toggleSendPreFader}
                  onToggleEnabled={toggleSendEnabled}
                  onRemoveSend={removeSendRoute}
                  onAddSend={addSendRoute}
                  onUpdateSendRoute={updateSendRoute}
                />
                </details>
              )}
            </article>)}
          </div>}
          {bottomTab === "device" && (!selectedTrack ? <div className="dock-empty">{t("track.selectTrackPrompt")}</div> : (
            <div className="device-dock-container">
              <div className="real-device-chain">
                {selectedTrack.effects.length === 0 ? <div className="dock-empty">{t("track.noEffects", { name: selectedTrack.name })}</div> : selectedTrack.effects.map((effect, index) => {
                  const health = selectedTrack.plugin_health.find(item => item.instance_id === effect.id);
                  const move = (offset: number) => {
                    const reordered = [...selectedTrack.effects];
                    const [item] = reordered.splice(index, 1);
                    reordered.splice(index + offset, 0, item);
                    void applyBatch(makeReplaceEffectChainCommand(selectedTrack, reordered, t("cmd.moveEffectNamed", { effect: effect.plugin_id.id })));
                  };
                  
                  const isDynamics = ["float.comp", "float.limiter", "float.gate"].includes(effect.plugin_id.id);

                  return (
                    <article className="rack-device" key={effect.id} ref={(node) => {
                      if (node) pluginHealthCardsRef.current.set(effect.id, node);
                      else pluginHealthCardsRef.current.delete(effect.id);
                    }}>
                      <strong>
                        {getEffectDisplayName(effect, pluginNames, t)}
                      </strong>
                      <div className="device-actions">
                        <button
                          type="button"
                          className="btn-open-plugin-editor"
                          disabled={openingPluginEditorId === effect.id}
                          onClick={() => void handleOpenPluginEditor(effect.id)}
                          aria-label={t("pluginEditor.openInWindow")}
                          title={t("pluginEditor.openInWindow")}
                        >
                          {openingPluginEditorId === effect.id ? "..." : t("pluginEditor.openInWindow")}
                        </button>
                        <button disabled={index === 0} onClick={() => move(-1)} aria-label={t("device.moveUp")}><Icon name="arrowUp" /></button>
                        <button disabled={index === selectedTrack.effects.length - 1} onClick={() => move(1)} aria-label={t("device.moveDown")}><Icon name="arrowDown" /></button>
                        <button onClick={() => void applyBatch(makeReplaceEffectChainCommand(selectedTrack, selectedTrack.effects.filter(candidate => candidate.id !== effect.id), t("cmd.removeEffectNamed", { effect: effect.plugin_id.id })))}>{t("device.remove")}</button>
                      </div>
                      <PluginHealthIndicator healthEntry={health} />
                      <button className={`device-bypass${effect.enabled ? " active" : ""}`} aria-pressed={effect.enabled} onClick={() => void applyBatch({ label: effect.enabled ? t("cmd.bypassEffectNamed", { effect: effect.plugin_id.id }) : t("cmd.enableEffectNamed", { effect: effect.plugin_id.id }), commands: [{ kind: "set_effect_enabled", payload: { instance: effect.id, enabled: !effect.enabled } }] })}>{effect.enabled ? t("device.enabled") : t("device.bypassed")}</button>
                      {canRetryPlugin(health?.status ?? "available") && <button ref={(node) => {
                        if (node) pluginHealthRetryButtonsRef.current.set(effect.id, node);
                        else pluginHealthRetryButtonsRef.current.delete(effect.id);
                      }} onClick={() => void run(() => invoke("reinstantiate_plugins", { instanceId: effect.id }))}>{t("device.retry")}</button>}
                      
                      {isDynamics && (
                        <GainReductionMeter instanceId={effect.id} />
                      )}

                      {effect.plugin_id.id === "float.drums" ? (
                        <DrumRackDevice
                          instanceId={effect.id}
                          params={effect.params}
                          revision={ui.project?.revision ?? 0}
                          onCommitParam={(id, next) => void applyBatch(makeSetEffectParamCommand(effect, id, next, t))}
                        />
                      ) : effect.plugin_id.id === "float.sampler" ? (
                        <SamplerRackDevice
                          instanceId={effect.id}
                          params={effect.params}
                          revision={ui.project?.revision ?? 0}
                          onCommitParam={(id, next) => void applyBatch(makeSetEffectParamCommand(effect, id, next, t))}
                        />
                      ) : effect.plugin_id.id === "float.synth" ? (
                        <SynthDevice
                          params={effect.params}
                          instanceId={effect.id}
                          onCommitParam={(id, next) => void applyBatch(makeSetEffectParamCommand(effect, id, next, t))}
                          onApplyPreset={(preset) => void applyBatch(makeSynthPresetCommand(effect, preset, t))}
                        />
                      ) : (
                        <GenericEffectParameterGrid
                          key={effect.id}
                          effect={effect}
                          parameterMetadata={parameterMetadata}
                          onCommit={(id, val) => commitEffectParam(effect, id, val)}
                          onPreview={(id, val) => {
                            invoke("preview_plugin_editor_parameter", { instanceId: effect.id, paramId: id, value: val }).catch(() => {});
                          }}
                        />
                      )}
                    </article>
                  );
                })}
                <div className="device-add-controls">
                {selectedTrack.kind === "midi" && !selectedTrack.effects.some((effect) => isInstrumentEffect(effect, pluginNames)) && (
                  <div className="effect-add">
                    <InstrumentCatalogPicker
                      key={`${selectedTrack.track_id}:${bottomOpen}`}
                      ariaLabel={t("device.instrumentBrowser")}
                      builtinEntries={builtinInstruments}
                      catalog={pluginNames}
                      trigger={t("device.addInstrument")}
                      onOpen={() => setEffectBrowserOpen(false)}
                      onInsert={handleInsertPluginFromCatalog}
                    />
                  </div>
                )}
                <div className="effect-add">
                  <button type="button" aria-haspopup="dialog" aria-expanded={effectBrowserOpen} onClick={() => {
                    setEffectBrowserOpen(open => !open);
                  }}>{t("device.addEffect")}</button>
                  {effectBrowserOpen && (
                    <PluginCatalogBrowser
                      ariaLabel={t("device.effectBrowser")}
                      builtinEntries={builtinEffects}
                      catalog={pluginNames}
                      roles={selectedTrack.kind === "midi" ? ["effect", "midi_effect"] : ["effect"]}
                      onDismiss={() => setEffectBrowserOpen(false)}
                      overlay
                      onInsert={(plugin) => {
                        handleInsertPluginFromCatalog(plugin);
                        setEffectBrowserOpen(false);
                      }}
                    />
                  )}
                </div>
                </div>
              </div>
              {selectedTrack.kind !== "master" && (
                <TrackSends
                  track={selectedTrack}
                  tracks={tracks}
                  sends={ui.project?.sends || []}
                  sendsDraft={sendsDraft}
                  layouts={pluginBusLayouts}
                  layoutsLoading={layoutsLoading}
                  layoutsError={layoutsError}
                  onRefreshLayouts={refreshPluginBusLayouts}
                  variant="device"
                  onPreviewGain={previewSendGain}
                  onCommitGain={commitSendGain}
                  onCancelGain={cancelSendGain}
                  onTogglePreFader={toggleSendPreFader}
                  onToggleEnabled={toggleSendEnabled}
                  onRemoveSend={removeSendRoute}
                  onAddSend={addSendRoute}
                  onUpdateSendRoute={updateSendRoute}
                />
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
          </div>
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

      <aside className="ai-pane" aria-label={t("layout.contextPanels")} hidden={!contextOpen}>
        <div className="context-header">
          <div><span className="eyebrow">{t("context.eyebrow")}</span><h2>{t(`context.tab${contextTab[0].toUpperCase()}${contextTab.slice(1)}` as "context.tabInspector" | "context.tabPartner" | "context.tabHistory" | "context.tabAnalysis")}</h2></div>
          <CloseButton className="context-close" label={t("song.close")} onClick={closeContext} />
        </div>
        <nav className="context-tabs" role="tablist" aria-label={t("layout.contextPanels")} onKeyDown={(event) => {
          if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
          event.preventDefault();
          event.stopPropagation();
          const tabs = ["inspector", "partner", "history", "analysis"] as const;
          const index = tabs.indexOf(contextTab);
          const next = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1 : (index + (event.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length;
          setContextTab(tabs[next]);
          event.currentTarget.querySelectorAll<HTMLButtonElement>("[role=tab]")[next]?.focus();
        }}>
          {(["inspector", "partner", "history", "analysis"] as const).map((tab) => <button id={`context-tab-${tab}`} tabIndex={contextTab === tab ? 0 : -1} key={tab} role="tab" aria-selected={contextTab === tab} aria-controls={`context-panel-${tab}`} className={contextTab === tab ? "active" : ""} onClick={() => setContextTab(tab)}>{t(`context.tab${tab[0].toUpperCase()}${tab.slice(1)}` as "context.tabInspector" | "context.tabPartner" | "context.tabHistory" | "context.tabAnalysis")}</button>)}
        </nav>
        {contextTab === "analysis" && <section id="context-panel-analysis" role="tabpanel" aria-labelledby="context-tab-analysis">
          <div className="semantic-panel">
            <div className="section-heading">
              <div>
                <h2>{t("context.semanticTitle")}</h2>
                <span>{semanticSummary?.semantic_available ? t("context.available") : t("context.unavailable")}</span>
              </div>
            </div>
            <div className="semantic-row">
              <strong>{t("context.similarTitle")}</strong>
              <span>{t("context.matchesCount", { count: semanticSummary?.similarity.matches.length ?? 0 })}</span>
            </div>
            <div className="semantic-row">
              <strong>{t("context.proposalSpacing")}</strong>
              <span>
                {semanticSummary?.diversification.proposals
                  .map((proposal) =>
                    proposal.nearest_distance === null
                      ? t("common.na")
                      : proposal.nearest_distance.toFixed(3),
                  )
                  .join(" · ") || t("common.na")}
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
            <button className="secondary icon-button partner-settings-button" aria-label={partnerFullScreen ? t("partner.restorePanel") : t("partner.fullScreen")} title={partnerFullScreen ? t("partner.restorePanel") : t("partner.fullScreen")} onClick={() => setPartnerFullScreen((value) => !value)}>
              <Icon name={partnerFullScreen ? "collapse" : "expand"} />
            </button>
            <button className="secondary icon-button partner-settings-button" aria-label={t("partner.settings")} title={t("partner.settings")} onClick={() => setShowSettings(true)}>
              <Icon name="settings" />
            </button>
          </div>

          <nav className="partner-view-tabs" role="tablist" aria-label={t("partner.viewsLabel")}>
            <button type="button" role="tab" aria-selected={partnerView === "chat"} className={partnerView === "chat" ? "active" : ""} onClick={() => setPartnerView("chat")}>{t("partner.chatTab")}</button>
            <button type="button" role="tab" aria-selected={partnerView === "proposals"} className={partnerView === "proposals" ? "active" : ""} onClick={() => setPartnerView("proposals")}>{t("partner.proposalsTab")}<span className="partner-tab-count">{pendingDrafts.length}</span></button>
          </nav>

          {!appSettings?.ai?.provider ? (
            <div className="ai-not-configured">
              <p>{t("partner.notConfigured")}</p>
              <button className="btn-confirm" onClick={() => setShowSettings(true)}>{t("partner.btnConfigure")}</button>
            </div>
          ) : partnerView === "chat" ? (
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
                    <div key={msg.id} className={`chat-message role-${msg.role}`} data-chat-message-id={msg.id}>
                      <div className="chat-message-meta">
                        <span>{msg.role === "user" ? t("partner.roleYou") : t("partner.rolePartner")}</span>
                        <span>{msg.provider} · {msg.scope}</span>
                      </div>
                      {msg.streaming && !msg.content ? (
                        <div className="ai-magic-wait" role="status" aria-live="polite">
                          <div className="ai-magic-wave" aria-hidden="true">
                            <span /><span /><span /><span /><span /><span /><span />
                          </div>
                          <div className="ai-magic-copy">
                            <strong>{aiStageLabel(aiStage, t)}</strong>
                            <small>{t("partner.elapsed", { seconds: aiElapsedSeconds })}</small>
                          </div>
                          <button className="secondary icon-button ai-wait-cancel" aria-label={t("partner.cancel")} title={t("partner.cancel")} onClick={cancelActiveAiRequest}><Icon name="stop" /></button>
                        </div>
                      ) : (
                        <>
                          <div className={`chat-message-text${msg.streaming ? " is-streaming" : ""}`}><MarkdownMessage>{msg.content}</MarkdownMessage></div>
                          {msg.role === "model" && /\[(CONFIRMED FACTS|INFERENCES|GENERAL ADVICE)\]/.test(msg.content) && (
                            <div className="grounding-legend" aria-label="Answer evidence categories">
                              <span className="grounding-badge fact">Confirmed facts</span>
                              <span className="grounding-badge inference">Inferences</span>
                              <span className="grounding-badge advice">General advice</span>
                            </div>
                          )}
                        </>
                      )}
                      {msg.draftId && (
                        <div className="chat-message-draft">
                          <span>{t("partner.draftGenerated")}</span>
                          <button type="button" className="text-link" onClick={() => setFocusPartnerTarget({ kind: "draft", id: msg.draftId! })}>{msg.draftId.slice(0, 8)} · {t("partner.openDraft")}</button>
                        </div>
                      )}
                      {msg.route && (
                        <details className="ai-route-details">
                          <summary>{t("partner.routeDetails")} · {routeSourceLabel(msg.route.source, t)} · {routeModeLabel(msg.route.mode, t)}</summary>
                          <p>{routeReasonLabel(msg.route.reason, t)}</p>
                          {msg.route.confidence !== null && <small>{t("partner.routeConfidence", { value: Math.round(msg.route.confidence * 100) })}</small>}
                          <div className="ai-route-context">
                            <strong>{t("partner.routeContext")}</strong>
                            {[msg.route.project_summary && t("partner.routeContextProject"), msg.route.selection_detail && t("partner.routeContextSelection"), msg.route.timeline_structure && t("partner.routeContextTimeline"), msg.route.plugin_catalog && t("partner.routeContextPlugins"), msg.route.action_catalog && t("partner.routeContextActions"), msg.route.command_schema && t("partner.routeContextSchema")].filter(Boolean).join(" · ") || t("common.na")}
                          </div>
                        </details>
                      )}
                      {msg.proposalStatus === "needs_repair" && (
                        <div className="ai-repair-card" role="status">
                          <strong>Proposal needs repair</strong>
                          <ul>{msg.validationErrors?.map((issue) => <li key={`${issue.code}:${issue.message}`}>{issue.message}</li>)}</ul>
                          <button className="secondary" type="button" onClick={() => void submitAiPrompt(msg.sourcePrompt ?? lastPrompt, true)}>
                            Repair and retry
                          </button>
                        </div>
                      )}
                      {!!msg.planArtifacts?.length && (
                        <details className="ai-plan-artifacts">
                          <summary>Generation stages ({msg.planArtifacts.length})</summary>
                          <ol>{msg.planArtifacts.map((artifact) => <li key={artifact.stage}><b>{artifact.stage}</b> · {artifact.status}</li>)}</ol>
                        </details>
                      )}
                    </div>
                  ))}
                </>
              )}

              {aiError && (
                <div className="ai-error-container" role="alert">
                  <span className="ai-error-text"><strong>{t("partner.errorPrefix")}</strong> {aiError}</span>
                  <button className="secondary icon-button ai-retry-button" aria-label={t("partner.btnRetry")} title={t("partner.btnRetry")} onClick={() => void submitAiPrompt(lastPrompt, true)}><Icon name="refresh" /></button>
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
                  <label className="ai-scope-select">
                    <span>{t("ai.scopeMode")}</span>
                    <select aria-label={t("ai.scopeMode")} value={effectiveAiScopeMode} onChange={(event) => setAiScopeMode(event.target.value as AiScopeMode)} disabled={aiGenerating}>
                      <option value="project">{t("ai.scopeProjectOption")}</option>
                      <option value="selection" disabled={!hasAiSelection}>{t("ai.scopeSelectionOption")}</option>
                    </select>
                  </label>
                </div>
                <div className="ai-prompt-field">
                  <label>
                    <span className="sr-only">{t("aiDock.label")}</span>
                    <textarea
                      ref={aiPromptRef}
                      value={aiPrompt}
                      rows={2}
                      onChange={(event) => {
                        setAiPrompt(event.target.value);
                        event.currentTarget.style.height = "auto";
                        event.currentTarget.style.height = `${Math.min(event.currentTarget.scrollHeight, 132)}px`;
                      }}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing && !aiGenerating) {
                          event.preventDefault();
                          void submitAiPrompt();
                        }
                      }}
                      placeholder={t("aiDock.placeholder")}
                    />
                  </label>
                  <button className="ai-send-button" type="submit" aria-label={t("partner.send")} title={t("partner.send")} disabled={ui.busy || aiGenerating || !aiPrompt.trim()}><Icon name="send" /></button>
                </div>
                <span className="sr-only" role="status" aria-live="polite">{aiAnnouncement}</span>
              </form>
            </>
          ) : null}

          {partnerView === "proposals" && <><div className="section-heading partner-proposals-heading">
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
                  data-proposal-id={draft.draft_id}
                >
                  <div className="proposal-meta">
                    <span>{t("partner.sourceAi")} · {draft.session_id.slice(0, 8)}</span>
                    {draft.destructive && <b>{t("partner.destructive")}</b>}
                  </div>
                  <h3>{draft.label}</h3>
                  {chatMessages.some((message) => message.draftId === draft.draft_id) && (
                    <button type="button" className="text-link proposal-origin-link" onClick={() => {
                      const origin = chatMessages.find((message) => message.draftId === draft.draft_id);
                      if (origin) setFocusPartnerTarget({ kind: "chat", id: origin.id });
                    }}>{t("partner.originMessage")}</button>
                  )}
                  <div className={`ai-execution-status status-${draft.execution_status}`} role="status">
                    <strong>{executionStatusLabel(draft.execution_status, t)}</strong>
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
                                    ? updatePlanSelection(draft.plan, existing, step.command_index, true)
                                    : updatePlanSelection(draft.plan, existing, step.command_index, false),
                                };
                              })}
                            />
                            <span>
                              <strong>{planStepLabel(step, t)}</strong>
                              {(planDependencies(draft.plan).get(step.command_index) ?? []).length > 0 && (
                                <small className="ai-plan-dependency">{t("partner.planDependsOn", { steps: (planDependencies(draft.plan).get(step.command_index) ?? []).map((index) => planStepLabel(draft.plan.find((item) => item.command_index === index) ?? step, t)).join(" · ") })}</small>
                              )}
                              <details><summary>{t("partner.commandDetails")}</summary><code>{step.action_id}</code></details>
                            </span>
                          </label>
                        );
                      })}
                      {draft.plan.some((step) => ["set_track_param", "set_effect_param", "set_clip_gain"].includes(step.action_id)) && (
                        <div className="ai-plan-strength">
                          <span>{t("partner.strength")}</span>
                          <Knob label={t("partner.strength")} value={planStrength[draft.draft_id] ?? draft.strength} min={0} max={1} step={0.05} defaultValue={draft.strength}
                            format={value => `${Math.round(value * 100)}%`} onChange={value => setPlanStrength(current => ({ ...current, [draft.draft_id]: value }))} onCommit={() => {}} />
                        </div>
                      )}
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
                      {t("partner.semanticSpacing", { distance: draft.semantic_distance.nearest_distance === null ? t("common.na") : draft.semantic_distance.nearest_distance.toFixed(3) })}
                    </div>
                  )}
                  <details className="proposal-diff-details">
                    <summary>{t("partner.changeCount", { count: draft.diff.changes.length })}</summary>
                    <ul>
                      {draft.diff.changes.map((change, index) => (
                        <li key={`${draft.draft_id}-${index}`}>{diffLine(change, t)}</li>
                      ))}
                    </ul>
                  </details>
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
                        {previews[draft.draft_id].delta.integrated_lufs?.toFixed(2) ?? t("common.na")} ·
                        Δ Peak{" "}
                        {previews[draft.draft_id].delta.true_peak_dbtp?.toFixed(2) ?? t("common.na")} dB
                      </span>
                      {(previews[draft.draft_id].proposed.analysis.loudness?.true_peak_dbtp ?? -Infinity) >= 0 && (
                        <p role="alert" className="error-text">
                          Proposed render clips at {previews[draft.draft_id].proposed.analysis.loudness?.true_peak_dbtp.toFixed(2)} dBTP.
                        </p>
                      )}
                    </div>
                  )}
                  {draft.analysis_before && draft.analysis_after && (
                    <details className="analysis-diff" style={{ margin: "8px 0", fontSize: "0.9em" }}>
                      <summary>{t("partner.analysisTitle")}</summary>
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
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_before.loudness?.integrated_lufs?.toFixed(2) ?? t("common.na")}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_after.loudness?.integrated_lufs?.toFixed(2) ?? t("common.na")}</td>
                            <td style={{ textAlign: "right", padding: "4px", color: ((draft.analysis_after.loudness?.integrated_lufs ?? 0) - (draft.analysis_before.loudness?.integrated_lufs ?? 0)) >= 0 ? "green" : "red" }}>
                              {((draft.analysis_after.loudness?.integrated_lufs ?? 0) - (draft.analysis_before.loudness?.integrated_lufs ?? 0)).toFixed(2)}
                            </td>
                          </tr>
                          <tr style={{ borderBottom: "1px solid var(--line-soft)" }}>
                            <td style={{ padding: "4px" }}>{t("partner.metricCentroid")}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_before.spectrum?.centroid_hz?.toFixed(1) ?? t("common.na")}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_after.spectrum?.centroid_hz?.toFixed(1) ?? t("common.na")}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>
                              {((draft.analysis_after.spectrum?.centroid_hz ?? 0) - (draft.analysis_before.spectrum?.centroid_hz ?? 0)).toFixed(1)}
                            </td>
                          </tr>
                        </tbody>
                      </table>
                    </details>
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
                        value={refineRouting[draft.draft_id] ?? (canUseAdjustRouting(draft.plan) ? "adjust" : "replace")}
                        aria-label={t("partner.refineTitle")}
                        onChange={(e) => {
                          const value = e.target.value;
                          if (value === "adjust" || value === "extend" || value === "replace") {
                            setRefineRouting((prev) => ({ ...prev, [draft.draft_id]: value }));
                          }
                        }}
                        style={{ padding: "4px", fontSize: "0.9em" }}
                      >
                        <option value="adjust" disabled={!canUseAdjustRouting(draft.plan)}>{t("partner.refineAdjust")}</option>
                        <option value="extend">{t("partner.refineExtend")}</option>
                        <option value="replace">{t("partner.refineReplace")}</option>
                      </select>
                      <input
                        type="text"
                        placeholder={t("partner.refinePlaceholder")}
                        value={refineFeedback[draft.draft_id] ?? ""}
                        onChange={(e) => setRefineFeedback(prev => ({ ...prev, [draft.draft_id]: e.target.value }))}
                        disabled={refiningDraftIds.has(draft.draft_id)}
                        style={{ flex: 1, padding: "4px", fontSize: "0.9em" }}
                      />
                      <button
                        disabled={refiningDraftIds.has(draft.draft_id) || !(refineFeedback[draft.draft_id] ?? "").trim()}
                        aria-busy={refiningDraftIds.has(draft.draft_id)}
                        onClick={() => void submitAiRefine(draft, refineRouting[draft.draft_id] ?? (canUseAdjustRouting(draft.plan) ? "adjust" : "replace"), refineFeedback[draft.draft_id] ?? "")}
                        style={{ padding: "4px 12px", fontSize: "0.9em" }}
                      >
                        {refiningDraftIds.has(draft.draft_id) ? t("partner.refineBusy") : t("partner.refineExecute")}
                      </button>
                    </div>
                    <small className="refine-routing-hint">
                      {(refineRouting[draft.draft_id] ?? (canUseAdjustRouting(draft.plan) ? "adjust" : "replace")) === "extend"
                        ? t("partner.refineExtendHint")
                        : (refineRouting[draft.draft_id] ?? (canUseAdjustRouting(draft.plan) ? "adjust" : "replace")) === "replace"
                        ? t("partner.refineReplaceHint")
                        : t("partner.refineAdjustHint")}
                    </small>
                  </div>
                  <div className="card-actions">
                    <button
                      className="secondary"
                      disabled={previewingDraftIds.has(draft.draft_id)}
                      aria-busy={previewingDraftIds.has(draft.draft_id)}
                      onClick={() => {
                        setPreviewingDraftIds((current) => new Set(current).add(draft.draft_id));
                        void run(async () => {
                          const result = await invoke<ComparePreviewResult>("compare_preview", {
                            draftId: draft.draft_id,
                            range: null,
                          });
                          setPreviews((current) =>
                            addPreviewToCacheBudget(current, draft.draft_id, result),
                          );
                        }, false).finally(() => setPreviewingDraftIds((current) => {
                          const next = new Set(current);
                          next.delete(draft.draft_id);
                          return next;
                        }));
                      }}
                    >
                      {previewingDraftIds.has(draft.draft_id) ? t("partner.stagePreview") : t("partner.btnABRender")}
                    </button>
                    {previews[draft.draft_id] && (
                      <>
                        <label className="preview-loudness-match">
                          <input
                            type="checkbox"
                            checked={loudnessMatchedPreview}
                            onChange={(event) => setLoudnessMatchedPreview(event.target.checked)}
                          />
                          Loudness-matched A/B
                        </label>
                        <button
                          className="secondary"
                          onClick={() => void playPreview(draft.draft_id, "base")}
                        >
                          {t("partner.btnACurrent")}
                        </button>
                        <button
                          className="secondary"
                          onClick={() => void playPreview(draft.draft_id, "proposed")}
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
          </div></>}
          {partnerView === "proposals" && inactiveDrafts.length > 0 && (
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
          <div id="context-panel-inspector" role="tabpanel" aria-labelledby="context-tab-inspector"><ContextInspector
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
              return applyBatch(batch, "ui", undefined, ui.project?.revision);
            }}
            onOpenPartner={() => revealContextPanel("partner")}
            onShowDeviceChain={() => { openBottomTab("device"); closeContext(); }}
            onShowClipDetail={() => { openBottomTab("clip"); closeContext(); }}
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

        {contextTab === "history" && <section id="context-panel-history" role="tabpanel" aria-labelledby="context-tab-history" className="history-section">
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
                  {entry.diff_summary.operations.join(", ")} · {t("history.snapshotArrow", { from: entry.base_snapshot_id, to: entry.resulting_snapshot_id })} · {t("history.undoLabel", { label: entry.undo_label })}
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
        {ui.project.load_notice && ui.project.load_notice !== dismissedLoadNotice && (
          <div className="notice" role="status">
            <span>{ui.project.load_notice}</span>
            <CloseButton size="sm" className="notice-dismiss" label={t("error.dismiss")} onClick={() => setDismissedLoadNotice(ui.project?.load_notice ?? null)} />
          </div>
        )}
        {templateNotice && (
          <div className="notice" role="status">
            <span>{templateNotice}</span>
            <CloseButton size="sm" className="notice-dismiss" label={t("error.dismiss")} onClick={() => setTemplateNotice(null)} />
          </div>
        )}
        {undoNotice && (
          <div className="notice undo-notice" role="status">
            <span>{undoNotice.message}</span>
            <button className="undo-notice-action" disabled={ui.busy || !ui.project.can_undo || !undoNoticeCanUndo} onClick={() => {
              dismissUndoNotice();
              void run(() => invoke("undo"));
            }}>{t("transport.undo")}</button>
            <CloseButton size="sm" className="notice-dismiss" label={t("error.dismiss")} onClick={dismissUndoNotice} />
          </div>
        )}
        {ui.error && <div className="error" role="alert"><span>{ui.error}</span><CloseButton size="sm" className="notice-dismiss" label={t("error.dismiss")} onClick={() => dispatch({ type: "error", error: null })} /></div>}
        {syncBanner === "stale" && (
          <div className="notice" role="status" data-testid="sync-stale-banner">
            {t("sync.stale")}
            <button style={{ marginLeft: 8 }} onClick={retrySync}>{t("sync.retry")}</button>
          </div>
        )}
        </div>
        <button type="button" className="audio-backend-status" title={backend?.detail || t("settings.tabAudio")} onClick={() => void openSettings()}>
          {t(backend?.state === "running" ? "statusbar.audioActive" : backend?.state === "transport_only" ? "statusbar.audioUnavailable" : "statusbar.audioStarting")}
        </button><span title={t("settings.projectSampleRate")}>{ui.project.sample_rate / 1000} kHz</span><details className="audio-event-history">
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
        </div><span data-testid="statusbar-tracks" data-track-count={tracks.length} data-revision={ui.project.revision}>{t("statusbar.tracksCount", { count: tracks.length })}</span><span>{ui.project.media_issues?.length ? t("statusbar.warningsCount", { count: ui.project.media_issues.length }) : t("statusbar.noWarnings")}</span>
        {pluginHealthAttentionTargets.length > 0 && (
          <details className="audio-event-history plugin-health-attention" ref={pluginHealthAttentionRef}>
            <summary>{t("statusbar.pluginHealthAttention", { count: pluginHealthAttentionTargets.length })}</summary>
            <div role="group" aria-label={t("statusbar.pluginHealthAttention", { count: pluginHealthAttentionTargets.length })}>
              {pluginHealthAttentionTargets.map(({ track, effect, index, status }) => {
                const targetLabel = t("statusbar.pluginHealthTarget", {
                  trackName: track.name,
                  number: index + 1,
                  status,
                });
                const targetTitle = t("statusbar.pluginHealthTargetTitle", {
                  trackName: track.name,
                  number: index + 1,
                });
                return (
                  <button
                    key={effect.id}
                    type="button"
                    title={targetTitle}
                    aria-label={targetTitle}
                    onClick={() => {
                      pendingPluginHealthTargetRef.current = { trackId: track.track_id, effectId: effect.id };
                      setSelectedTrackId(track.track_id);
                      openBottomTab("device");
                      if (pluginHealthAttentionRef.current) pluginHealthAttentionRef.current.open = false;
                    }}
                  >
                    {targetLabel}
                  </button>
                );
              })}
            </div>
          </details>
        )}
        <button onClick={() => setPaletteOpen(true)}>{t("statusbar.btnCommands")}</button>
      </footer>
      {paletteOpen && <CommandPalette
        commands={paletteCommands.map(({ group, ...item }) => ({
          ...item,
          meta: paletteGroupLabel(group),
        }))}
        title={t("palette.availableCommands")}
        searchPlaceholder={t("palette.searchPlaceholder")}
        emptyMessage={t("palette.noMatches")}
        clearLabel={t("plugins.clearSearch")}
        escapeLabel="ESC"
        onClose={() => setPaletteOpen(false)}
      />}
      {showExportDialog && (
        <div className="export-dialog-backdrop" onClick={() => !isExporting && setShowExportDialog(false)}>
          <div ref={exportFocus.dialogRef} onKeyDown={exportFocus.onKeyDown} tabIndex={-1} className="export-dialog-content export-audio-dialog" role="dialog" aria-modal="true" aria-labelledby="export-title" onClick={(e) => e.stopPropagation()}>
            <div className="modal-header export-dialog-header">
              <h3 id="export-title">{t("export.title")}</h3>
              <CloseButton label={t("export.close")} disabled={isExporting} onClick={() => { setShowExportDialog(false); setExportProgress(null); }} />
            </div>

            <div className="export-fields">
              <div className="export-field">
                <label htmlFor="export-output-path">{t("export.outputPath")}</label>
                <div className="path-row">
                  <input
                    type="text"
                    id="export-output-path"
                    value={exportConfig.output_path}
                    onChange={(e) => setExportConfig({ ...exportConfig, output_path: e.target.value })}
                    placeholder={t("export.outputPathPlaceholder")}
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
                            filters: [{ name: t("export.wavAudioFilter"), extensions: ["wav"] }]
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
                <label htmlFor="export-sample-rate">{t("export.sampleRate")}</label>
                <select
                  id="export-sample-rate"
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
                <label htmlFor="export-bit-depth">{t("export.bitDepth")}</label>
                <select
                  id="export-bit-depth"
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
                <label htmlFor="export-range">{t("export.range")}</label>
                <select
                  id="export-range"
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
                <label htmlFor="export-tail-seconds">{t("export.tailSeconds")}</label>
                <input
                  type="number"
                  min={0}
                  max={120}
                  step={0.1}
                  id="export-tail-seconds"
                  value={exportConfig.tail_seconds}
                  onChange={(e) => setExportConfig({ ...exportConfig, tail_seconds: Number(e.target.value) })}
                  disabled={isExporting}
                />
              </div>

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
            // Model lookup may complete through a callback from an older
            // render. Keep general/audio edits made while it was waiting.
            const latest = appSettingsRef.current;
            if (latest) void persistSettings({ ...latest, ai }, false);
          }}
          onClose={() => setShowSettings(false)}
          onInsertPlugin={(plugin) => {
            handleInsertPluginFromCatalog(plugin);
            setShowSettings(false);
          }}
          onPluginCatalogChange={handlePluginCatalogChange}
          onPluginScanStarted={() => setPluginCatalogScanActive(true)}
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
      {showShortcutsHelp && <ShortcutsDialog t={t} onClose={() => setShowShortcutsHelp(false)} />}
      {showCloudConsentWarning && (
        <div className="export-dialog-backdrop cloud-consent-backdrop" onClick={() => { setShowCloudConsentWarning(false); setPendingPromptForConsent(null); }}>
          <div className="export-dialog-content cloud-consent-dialog" role="dialog" aria-modal="true" aria-labelledby="cloud-consent-title" onClick={(e) => e.stopPropagation()}>
            <div className="modal-header export-dialog-header">
              <h3 id="cloud-consent-title">{t("ai.consentTitle")}</h3>
              <CloseButton label={t("common.close")} onClick={() => { setShowCloudConsentWarning(false); setPendingPromptForConsent(null); }} />
            </div>
            <p className="cloud-consent-body">
              {t("ai.consentBody")}
            </p>
            <div className="export-actions cloud-consent-actions">
              <button className="btn-cancel" onClick={() => { setShowCloudConsentWarning(false); setPendingPromptForConsent(null); }}>{t("ai.consentCancel")}</button>
              <button className="btn-confirm" onClick={handleCloudConsentAgree}>{t("ai.consentAgree")}</button>
            </div>
          </div>
        </div>
      )}
    </main>
  );
}
