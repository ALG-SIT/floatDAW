import { handleNativeTextEdit } from "./nativeTextEdit";
import { ClipPreview } from "./components/ClipPreview";
import { availableBottomTabsFor, resolveBottomTab, type BottomTab } from "./bottomTabs";
import { PanelTabs } from "./components/PanelTabs";
import { PanelSplitter } from "./components/PanelSplitter";
import { SectionNavigator } from "./components/SongMap";
import { songMap, type SongSection } from "./songMap";
import { applySectionSelection } from "./sectionSelection";
import { ProgressIndicator } from "./components/ProgressIndicator";
import { Icon, type IconName } from "./components/Icon";
import { AnalysisPanel } from "./components/AnalysisPanel";
import { PartnerWorkCandidates } from "./components/PartnerWorkCandidates";
import GainReductionMeter from "./components/GainReductionMeter";
import EffectParamSlider from "./components/EffectParamSlider";
import DeviceChain from "./components/DeviceChain";
import { metadataForEffect } from "./components/GenericEffectParameterGrid";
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
import { type SnapMode } from "./arrangementEditing";
import Fader from "./components/Fader";
import Knob, { formatPan } from "./components/Knob";
import PeakMeter from "./components/PeakMeter";
import MasterMeter from "./components/MasterMeter";
import SpectrumAnalyzer from "./components/SpectrumAnalyzer";
import TrackHeader from "./components/TrackHeader";
import { trackColor } from "./components/trackColors";
import { RealtimeParamPreview } from "./realtimeParamPreview";
import { readEditorPreferences, writeSnapMode, subscribeEditorPreferences } from "./editorPreferences";
import SettingsModal from "./components/SettingsModal";
import { applyThemePreference } from "./theme";
import { SaveTemplateModal } from "./components/SaveTemplateModal";
import { CommandPalette } from "./components/CommandPalette";
import { ShortcutsDialog, shortcutHint } from "./components/ShortcutsDialog";
import { TempoMapEditor } from "./components/TempoMapEditor";
import { useUndoNotice } from "./useUndoNotice";
import { AuditionScheduler } from "./auditionScheduler";
import { normalizeClipGainFromPeaks } from "./clipNormalize";
import { TrackSends, sendRouteKey } from "./components/TrackSends";
import { ChannelStripInserts } from "./components/ChannelStripInserts";
import { LoopLibrary, type LoopLibraryIndexStatus, type SemanticLoopResult } from "./components/LoopLibrary";
import {
  BrowserPluginResults,
  filterCatalogPlugins,
  PluginCatalogBrowser,
  type BuiltinPluginBrowserEntry,
} from "./components/PluginCatalogBrowser";
import { InstrumentCatalogPicker } from "./components/InstrumentCatalogPicker";
import { SYNTH_PRESETS } from "./components/SynthDevice";
import { isPartnerMagicAudioBusy, usePartnerMagic } from "./partnerMagic";
import { handleImeEnterKeyDown, imeCompositionEnded, imeCompositionInterrupted, imeCompositionStarted, imeConfirmationTaskEnded, imeEnterKeyUp, type ImeEnterState } from "./imeEnter";

/**
 * How long the Enter that confirms an IME composition stays guarded after compositionend.
 * WebKit/WKWebView can deliver compositionend and the confirming keydown in different
 * event-loop tasks, so a microtask clear would disarm the guard too early. A later Enter
 * (after this window) is an intentional send. 100 ms is an estimate; it is not measured on WebKit hardware.
 */
const IME_CONFIRM_WINDOW_MS = 100;
export { SYNTH_DEFAULTS, SYNTH_PRESETS } from "./components/SynthDevice";
import { formatMessage, resolveLanguage, useI18n } from "./i18n";
import type { MessageKey } from "./locales/en";
import { describeExportError } from "./exportErrors";
import { EXPORT_FORMATS, exportFormatFromPath, withExportExtension, normalizeExportOptions, type ExportFileFormat } from "./exportFormat";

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
  productionSessionId?: string;
  proposalStatus?: "not_requested" | "ready" | "needs_repair";
  validationErrors?: { code: string; message: string }[];
  planArtifacts?: { stage: string; status: string; content: unknown }[];
  /** What the Partner said and did while answering; absent on messages saved before this existed. */
  activity?: PartnerActivity;
}

export function localizedRouterFallback(
  route: AiRouteSummary,
  t: (key: MessageKey) => string,
): string | null {
  if (route.source !== "fallback") return null;
  switch (route.reason) {
    case "clarification_router_context_limit": return t("partner.fallbackContextLimit");
    case "clarification_missing_user_message": return t("partner.fallbackMissingRequest");
    case "clarification_router_timeout":
    case "clarification_router_unavailable": return t("partner.fallbackRouterUnavailable");
    default: return null;
  }
}

interface AiProgressPlanStep {
  text: string;
  status: "pending" | "in_progress" | "done" | "blocked";
}

export interface AiRouteSummary {
  mode: "answer_only" | "answer_with_project_context" | "propose_project_edit" | "ask_clarifying_question";
  project_summary: boolean;
  selection_detail: boolean;
  timeline_structure: boolean;
  plugin_catalog: boolean;
  action_catalog: boolean;
  command_schema: boolean;
  source: "llm" | "jev" | "fallback";
  plan_required: boolean;
  audio_analysis: boolean;
  draft_only: boolean;
  response_language: string;
  remember_preference: boolean;
  requires_new_track: boolean;
  requires_new_clip: boolean;
  plan_kind: "mix" | "midi_track" | "effect" | "audio_clip" | "song_structure" | "song_part";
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

export function planDependencies(plan: AiPlanStep[]): Map<number, number[]> {
  const indices = new Set(plan.map((step) => step.command_index));
  return new Map(plan.flatMap((step) => {
    const required = (step.requires_command_indices ?? []).filter((index) => indices.has(index) && index < step.command_index);
    return required.length ? [[step.command_index, required] as const] : [];
  }));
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
import ImportStageList from "./components/ImportStageList";
import RefineProgress from "./components/RefineProgress";
import { applyRefineStage, isCancelledError, startRefineProgress, type RefineProgress as RefineProgressState } from "./refineProgress";
import { completedFileCount } from "./importProgress";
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
import { formatMusicalTick, clipStartSample, meterPosition, sampleToBeatTick, type Viewport } from "./renderer";
import { noteName } from "./components/devices/deviceMath";
import PartnerRunSummary from "./components/PartnerRunSummary";
import PartnerActivityTimeline from "./components/PartnerActivityTimeline";
import { applyPartnerProgress, emptyActivity, finalizeActivity, type PartnerActivity, type PartnerProgressPayload } from "./partnerActivity";
import PreferenceCandidateCard from "./components/PreferenceCandidateCard";
import { partnerRun, preferenceCandidate } from "./partnerArtifacts";
import { groupHistory } from "./historyGroups";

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

const PREVIEW_MIME_TYPES: Record<string, string> = {
  wav: "audio/wav",
  wave: "audio/wav",
  aif: "audio/aiff",
  aiff: "audio/aiff",
  aifc: "audio/aiff",
  flac: "audio/flac",
  mp3: "audio/mpeg",
  m4a: "audio/mp4",
  mp4: "audio/mp4",
  alac: "audio/mp4",
  aac: "audio/aac",
  caf: "audio/x-caf",
};

function previewMimeType(path: string): string {
  const extension = path.split(".").pop()?.toLowerCase() ?? "";
  return PREVIEW_MIME_TYPES[extension] ?? "application/octet-stream";
}

function closeAudioContext(context: AudioContext | null): void {
  if (context && context.state !== "closed") void context.close().catch(() => {});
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

/** Who made a history edit, in words a person recognises (ids go in tooltips). */
const TRACK_KIND_KEYS = {
  audio: "track.kindAudio",
  midi: "track.kindMidi",
  bus: "track.kindBus",
  master: "track.kindMaster",
} as const satisfies Record<TrackDetail["kind"], MessageKey>;

function actorLabel(entry: DesktopState["history"][number], t: TranslateFn): string {
  if (entry.actor.type === "user") return t("history.actorYou");
  return entry.source === "mcp" ? t("history.actorExternal") : t("history.actorAi");
}

/** Wall-clock time of a history entry; timestamps are epoch milliseconds. */
function historyClock(timestamp: number): string | null {
  if (!Number.isFinite(timestamp) || timestamp < 1e11) return null;
  return new Date(timestamp).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

/** Elapsed recording time as mm:ss.s. */
function formatRecordingElapsed(frames: number, sampleRate: number): string {
  const seconds = sampleRate > 0 ? Math.max(0, frames) / sampleRate : 0;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds - minutes * 60;
  return `${String(minutes).padStart(2, "0")}:${rest.toFixed(1).padStart(4, "0")}`;
}

/** Human label for a clip, which has no name: where it starts, in bars. */
function clipBarLabel(clip: ClipDetail, timebase: Viewport, t: TranslateFn): string {
  const position = meterPosition(sampleToBeatTick(clipStartSample(clip, timebase), timebase), timebase.meterSegments ?? []);
  return t("clip.atBar", { bar: position.bar });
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

function draftStatusKey(status: Draft["status"]): MessageKey {
  const keys: Record<Draft["status"], MessageKey> = {
    pending: "partner.draftState.pending",
    adopted: "partner.draftState.adopted",
    rejected: "partner.draftState.rejected",
    expired: "partner.draftState.expired",
    outdated: "partner.draftState.outdated",
    failed: "partner.draftState.failed",
    cancelled: "partner.draftState.cancelled",
  };
  return keys[status];
}

function formatSignedDb(value: number | null | undefined, fallback: string): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return fallback;
  return `${value > 0 ? "+" : ""}${value.toFixed(1)} dB`;
}

const PARTNER_SUGGESTION_KEYS = [
  "partner.suggestion.chorus",
  "partner.suggestion.mixCheck",
  "partner.suggestion.drums",
] as const satisfies readonly MessageKey[];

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

function LivePartnerPlan({ plan, t }: {
  plan: AiProgressPlanStep[];
  t: (key: MessageKey, params?: Record<string, string | number>) => string;
}) {
  const complete = plan.filter((step) => step.status === "done").length;
  const statusKeys: Record<AiProgressPlanStep["status"], MessageKey> = {
    pending: "partner.planPending",
    in_progress: "partner.planCurrent",
    done: "partner.planDone",
    blocked: "partner.planBlocked",
  };
  return <div className="partner-live-plan" role="group" aria-labelledby="partner-live-plan-heading">
    <div className="partner-live-plan-heading" id="partner-live-plan-heading">{t("partner.planProgress", { complete, total: plan.length })}</div>
    <ol>{plan.map((step, index) => <li key={`${index}-${step.text}`} className={`plan-${step.status}`}>
      <span className="partner-plan-mark" aria-hidden="true">{step.status === "done" ? "✓" : step.status === "in_progress" ? "•" : "○"}</span>
      <span>{step.text}</span>
      <small>{t(statusKeys[step.status])}</small>
    </li>)}</ol>
  </div>;
}

function PartnerDecisionSummary({ summary, t }: {
  summary: string;
  t: (key: MessageKey) => string;
}) {
  return <p className="partner-decision-summary"><strong>{t("partner.decisionSummary")}</strong><span>{summary}</span></p>;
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
  minCenterWidth: number = 520,
  separatorWidth: number = 8,
): number {
  const maxAllowed = windowWidth - minCenterWidth - browserWidth - separatorWidth;
  const desiredWidth = windowWidth - clientX;
  return Math.max(200, Math.min(600, maxAllowed, desiredWidth));
}

export function constrainContextWidth(
  desiredWidth: number,
  windowWidth: number,
  minCenterWidth: number = 520,
  separatorWidth: number = 8,
): number {
  const maxAllowed = Math.max(200, windowWidth - minCenterWidth - separatorWidth);
  return Math.max(200, Math.min(600, desiredWidth, maxAllowed));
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

export { buildHttpMcpDescriptor, buildStdioMcpConfig } from "./mcpConfig";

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
  clipLabel: string;
  sampleRate: number;
  busy: boolean;
  onApplyBatch: (batch: Batch) => Promise<boolean>;
}



function ClipInspector({
  clip,
  trackName,
  clipLabel,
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
  useEffect(() => {
    setGain(clip.gain_db);
    setFadeInMs(fadeMs(clip.fades.fade_in, sampleRate));
    setFadeOutMs(fadeMs(clip.fades.fade_out, sampleRate));
    setFadeInCurve(clip.fades.fade_in?.curve ?? "linear");
    setFadeOutCurve(clip.fades.fade_out?.curve ?? "equal_power");
    const stretch = clip.content.type === "audio" ? clip.content.value.stretch : { type: "none" as const };
    setStretchMode(stretch.type);
    setStretchFactor(stretch.type === "rate" ? (stretch.value ?? 1) : 1);
    setPitchSemitones(clip.content.type === "audio" ? (clip.content.value.pitch_semitones ?? 0) : 0);
  }, [clip.clip_id, clip.gain_db, clip.fades, clip.content, sampleRate]);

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
            {trackName} · {clipLabel}
          </span>
        </div>
      </div>
      {clip.content.type === "audio" && <div className="mix-grid">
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
      </div>}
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
                const query = (channel: number) => invoke<{ data: number[]; channels: number }>("query_peaks_with_coverage", {
                  mediaId: audioVal.media_id, channel, startFrame: audioVal.source_start,
                  endFrame: audioVal.source_start + audioVal.source_len, bins: 1,
                });
                await normalizeClipGainFromPeaks(query, gain => {
                  onApplyBatch({
                    label: t("cmd.normalizeClip"),
                    commands: [
                      {
                        kind: "set_clip_gain",
                        payload: { clip: clip.clip_id, gain },
                      },
                    ],
                  });
                });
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

export default function App({ skipProjectStart = false, pluginCatalogVersion }: { skipProjectStart?: boolean; pluginCatalogVersion?: string } = {}) {
  const auditionSchedulerRef = useRef<AuditionScheduler | null>(null);
  if (!auditionSchedulerRef.current) {
    auditionSchedulerRef.current = new AuditionScheduler((instanceId, note, velocity) => {
      void invoke("trigger_instrument_note", { instanceId, note, velocity }).catch(() => undefined);
    });
  }
  useEffect(() => () => auditionSchedulerRef.current?.dispose(), []);
  const [ui, dispatch] = useReducer(reduceUiState, initialUiState);
  const nativeMenuActions = useRef<Record<string, () => void>>({});
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen<string>("float://native-menu-action", event => {
      if (cancelled) return;
      if (handleNativeTextEdit(event.payload)) return;
      if (!document.querySelector('[role="dialog"][aria-modal="true"]')) nativeMenuActions.current[event.payload]?.();
    }).then(stop => { if (cancelled) stop(); else unlisten = stop; }).catch(() => undefined);
    return () => { cancelled = true; unlisten?.(); };
  }, []);

  const timelineRef = useRef<TimelineRef | null>(null);
  const pendingTimelineSource = useRef<"ui" | "keyboard">("ui");
  const { t, setLanguage } = useI18n();
  const [appSettings, setAppSettings] = useState<AppSettings | null>(null);
  const appSettingsRef = useRef(appSettings);
  useEffect(() => { appSettingsRef.current = appSettings; }, [appSettings]);
  const [showProjectStart, setShowProjectStart] = useState(!skipProjectStart);
  const [loopEntries, setLoopEntries] = useState<LoopEntry[]>([]);
  const [loopSearch, setLoopSearch] = useState<{ query: string; results: SemanticLoopResult[]; semantic_available: boolean; degrade_code?: string; index?: { indexing: boolean; retry_pending?: boolean; retry_after_seconds?: number | null } } | null>(null);
  const [loopSearchBusy, setLoopSearchBusy] = useState<string | null>(null);
  const [loopIndexStatus, setLoopIndexStatus] = useState<LoopLibraryIndexStatus | null>(null);
  const [loopIndexRefreshBusy, setLoopIndexRefreshBusy] = useState(false);
  const loopIndexRefreshActiveRef = useRef(false);
  const loopSearchEpoch = useRef(0);
  const loopSearchIntentEpoch = useRef(0);
  const loopSearchActiveRef = useRef(false);
  const queuedLoopSearchRef = useRef<{ query: string; epoch: number } | null>(null);
  useEffect(() => () => {
    loopSearchEpoch.current += 1;
    queuedLoopSearchRef.current = null;
  }, []);
  const pollLoopIndexStatus = useCallback(async () => {
    const status = await invoke<LoopLibraryIndexStatus>("get_loop_library_index_status");
    setLoopIndexStatus(status);
    return status;
  }, []);
  const searchLoops = useCallback((query: string) => {
    const normalizedQuery = query.trim();
    if (!normalizedQuery) return;
    loopSearchIntentEpoch.current += 1;
    const epoch = ++loopSearchEpoch.current;
    queuedLoopSearchRef.current = { query: normalizedQuery, epoch };
    setLoopSearchBusy(normalizedQuery);

    const runNextSearch = async (): Promise<void> => {
      if (loopSearchActiveRef.current) return;
      const request = queuedLoopSearchRef.current;
      if (!request) return;
      queuedLoopSearchRef.current = null;
      loopSearchActiveRef.current = true;
      try {
        const result = await invoke<{ results: SemanticLoopResult[]; semantic_available: boolean; degrade_code?: string; index?: { indexing: boolean; retry_pending?: boolean; retry_after_seconds?: number | null } }>(
          "search_loop_library",
          { query: request.query, limit: 100 },
        );
        if (request.epoch === loopSearchEpoch.current) setLoopSearch({ query: request.query, ...result });
      } catch (error) {
        if (request.epoch === loopSearchEpoch.current) dispatch({ type: "error", error: errorMessage(error) });
      } finally {
        loopSearchActiveRef.current = false;
        if (queuedLoopSearchRef.current) {
          void runNextSearch();
        } else {
          setLoopSearchBusy(current => current === request.query ? null : current);
        }
      }
    };

    void runNextSearch();
  }, []);
  const invalidateLoopSearch = useCallback(() => {
    loopSearchEpoch.current += 1;
    loopSearchIntentEpoch.current += 1;
    queuedLoopSearchRef.current = null;
    setLoopSearch(null);
    setLoopSearchBusy(null);
  }, []);

  const [aiPrompt, setAiPrompt] = useState("");
  const aiPromptRef = useRef<HTMLTextAreaElement>(null);
  const imeComposingRef = useRef(false);
  const imeEnterStateRef = useRef<ImeEnterState>("idle");
  const imePromptFocusedRef = useRef(false);
  const imeConfirmationEpochRef = useRef(0);
  const [playingPreview, setPlayingPreview] = useState<string | null>(null);
  useEffect(() => {
    const onPointerDown = (event: PointerEvent) => {
      const prompt = aiPromptRef.current;
      if (prompt && event.target instanceof Node && !prompt.contains(event.target)) {
        imeEnterStateRef.current = imeCompositionInterrupted(imeEnterStateRef.current);
      }
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => document.removeEventListener("pointerdown", onPointerDown, true);
  }, []);
  const [aiAnnouncement, setAiAnnouncement] = useState("");
  const [chatMessages, setChatMessages] = useState<ChatMessage[]>([]);
  const chatViewportRef = useRef<HTMLDivElement | null>(null);
  const attachChatViewport = useCallback((node: HTMLDivElement | null) => {
    chatViewportRef.current = node;
    if (node) node.scrollTop = chatScrollRef.current.follow ? node.scrollHeight : chatScrollRef.current.top;
  }, []);
  const chatScrollRef = useRef({ follow: true, top: 0 });
  const [focusPartnerTarget, setFocusPartnerTarget] = useState<{ kind: "chat" | "draft"; id: string } | null>(null);
  useEffect(() => {
    const viewport = chatViewportRef.current;
    if (viewport && chatScrollRef.current.follow) viewport.scrollTop = viewport.scrollHeight;
  }, [chatMessages]);
  const [aiGenerating, setAiGenerating] = useState(false);
  const [aiProgressPlan, setAiProgressPlan] = useState<AiProgressPlanStep[]>([]);
  const [aiProgressSummary, setAiProgressSummary] = useState("");
  useEffect(() => {
    const viewport = chatViewportRef.current;
    if (viewport && chatScrollRef.current.follow) viewport.scrollTop = viewport.scrollHeight;
  }, [aiProgressPlan, aiProgressSummary]);
  const [aiScopeMode, setAiScopeMode] = useState<AiScopeMode>("project");
  const [refiningDraftIds, setRefiningDraftIds] = useState<Set<string>>(() => new Set());
  // Refinements are tracked apart from `aiRequestGateRef`: that gate admits one Partner chat request,
  // while a draft can be refined (and cancelled) at the same time as a chat message is running.
  const [refineProgressByDraft, setRefineProgressByDraft] = useState<Record<string, RefineProgressState>>({});
  const [previewingDraftIds, setPreviewingDraftIds] = useState<Set<string>>(() => new Set());
  useEffect(() => {
    if (!focusPartnerTarget) return;
    const selector = focusPartnerTarget.kind === "draft"
      ? `[data-proposal-id="${focusPartnerTarget.id}"]`
      : `[data-chat-message-id="${focusPartnerTarget.id}"]`;
    window.requestAnimationFrame(() => {
      document.querySelector<HTMLElement>(selector)?.scrollIntoView({ behavior: "smooth", block: "center" });
      setFocusPartnerTarget(null);
    });
  }, [focusPartnerTarget, ui.drafts]);
  const [aiElapsedSeconds, setAiElapsedSeconds] = useState(0);
  const [productionRefreshToken, setProductionRefreshToken] = useState(0);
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
    void listen<PartnerProgressPayload & { plan?: AiProgressPlanStep[]; summary?: string }>("float://ai-progress", (event) => {
      const { request_id: requestId, stage, plan, summary } = event.payload;
      setRefineProgressByDraft((current) => {
        const entry = Object.values(current).find((progress) => progress.requestId === requestId);
        if (!entry) return current;
        const next = applyRefineStage(entry, requestId, stage);
        return next === entry ? current : { ...current, [entry.draftId]: next };
      });
      if (!aiRequestGateRef.current.isCurrent(requestId)) return;
      if (stage === "partner_plan_updated") {
        if (plan) setAiProgressPlan(plan);
        setAiProgressSummary(summary ?? "");
        return;
      }
      if (summary !== undefined) setAiProgressSummary(summary);
      setChatMessages((messages) => messages.map((message) =>
        message.id === `assistant-${requestId}`
          ? { ...message, activity: applyPartnerProgress(message.activity ?? emptyActivity(requestId), event.payload) }
          : message,
      ));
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
  const {
    signal: partnerMagic,
    soundEnabled: partnerMagicSoundEnabled,
    setSoundEnabled: setPartnerMagicSoundEnabled,
  } = usePartnerMagic(ui.project, isPartnerMagicAudioBusy(
    Boolean(transport?.playing || transport?.plugin_state_capture_active || ui.project?.recording.recording),
    playingPreview !== null,
  ));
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
  const renderHistoryEntry = (entry: DesktopState["history"][number]) => {
    const clock = historyClock(entry.timestamp);
    return (
      <article key={entry.history_entry_id} title={`${entry.source} · ${entry.diff_summary.operations.join(", ")} · ${t("history.snapshotArrow", { from: entry.base_snapshot_id, to: entry.resulting_snapshot_id })}`}>
        <div>
          <strong>{entry.label}</strong>
          <span title={entry.actor.type === "ai" ? entry.actor.session_id : undefined}>{actorLabel(entry, t)}{clock ? ` · ${clock}` : ""}</span>
        </div>
        <details className="history-entry-details"><summary>{t("history.changesCount", { count: entry.diff_summary.change_count })}</summary><p>{t("history.revertsLabel", { label: entry.undo_label })}</p><small>{entry.diff_summary.operations.join(", ")}</small></details>
      </article>
    );
  };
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
  const [snapMode, setSnapModeState] = useState<SnapMode>(() => readEditorPreferences().snapMode);
  const setSnapMode = useCallback((mode: SnapMode) => {
    setSnapModeState(mode);
    writeSnapMode(mode);
  }, []);
  useEffect(() => subscribeEditorPreferences(preferences => setSnapModeState(preferences.snapMode)), []);
  const [previews, setPreviews] = useState<Record<string, ComparePreviewResult>>({});
  const [loudnessMatchedPreview, setLoudnessMatchedPreview] = useState(true);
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
    (tab: "partner" | "inspector" | "history" | "analysis") => {
      panelOpener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setContextTab(tab);
      setContextOpen(true);
      if (windowWidth <= 1366) setBrowserOpen(false);
    },
    [windowWidth],
  );
  const setLibraryOpen = useCallback((open: boolean) => {
    setBrowserOpen(open);
    if (open && windowWidth <= 1366) setContextOpen(false);
  }, [windowWidth]);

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
    // Tall windows have room for the whole channel strip; short ones keep the compact 280px dock.
    const defaultHeight = Math.max(PIANO_ROLL_MIN_DOCK_HEIGHT, Math.min(400, Math.round(initialEditorHeight * 0.3)));
    return clampBottomHeight(saved ?? defaultHeight, initialEditorHeight);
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

  const isNarrow = windowWidth <= 1366;

  const handleLeftKeyDown = useCallback((e: React.KeyboardEvent) => {
    let nextWidth = browserWidth;
    if (e.key === "ArrowLeft") {
      nextWidth = Math.max(150, browserWidth - 10);
    } else if (e.key === "ArrowRight") {
      nextWidth = calculateBrowserWidth(browserWidth + 10, isNarrow || !contextOpen ? 0 : constrainContextWidth(contextWidth, window.innerWidth - browserWidth - 8), window.innerWidth - (isNarrow || !contextOpen ? 8 : 16));
    } else {
      return;
    }
    e.preventDefault();
    setBrowserWidth(nextWidth);
    localStorage.setItem("float-browser-width", String(nextWidth));
  }, [browserWidth, contextWidth, contextOpen, isNarrow]);

  const handleRightKeyDown = useCallback((e: React.KeyboardEvent) => {
    const availableWidth = window.innerWidth - (browserOpen && !isNarrow ? browserWidth + 8 : 0);
    const currentWidth = constrainContextWidth(contextWidth, availableWidth);
    let nextWidth = currentWidth;
    if (e.key === "ArrowLeft") {
      nextWidth = constrainContextWidth(currentWidth + 10, availableWidth);
    } else if (e.key === "ArrowRight") {
      nextWidth = Math.max(200, currentWidth - 10);
    } else {
      return;
    }
    e.preventDefault();
    if (nextWidth === currentWidth) return;
    setContextWidth(nextWidth);
    localStorage.setItem("float-context-width", String(nextWidth));
  }, [contextWidth, browserWidth, browserOpen, isNarrow]);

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
  const browserQueryRef = useRef("");
  const updateBrowserQuery = (query: string) => {
    if (browserQueryRef.current !== query) loopSearchIntentEpoch.current += 1;
    browserQueryRef.current = query;
    setBrowserQuery(query);
  };
  const [forceNewInstrumentTrack, setForceNewInstrumentTrack] = useState(false);
  const [browserTab, setBrowserTab] = useState<"add" | "project" | "loops" | "sections">("add");
  const loopLibraryActiveRef = useRef(false);
  const loopLibraryLifecycleEpoch = useRef(0);
  useEffect(() => {
    const active = browserOpen && browserTab === "loops";
    if (loopLibraryActiveRef.current !== active) {
      loopLibraryLifecycleEpoch.current += 1;
      loopLibraryActiveRef.current = active;
    }
  }, [browserOpen, browserTab]);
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
  const [bottomTab, setBottomTab] = useState<BottomTab>("mixer");
  const [bottomOpen, setBottomOpen] = useState(true);
  const bottomToggleRef = useRef<HTMLButtonElement>(null);
  const openBottomTab = useCallback((tab: BottomTab) => {
    setBottomTab(tab === "device" ? "mixer" : tab);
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
  const [exportFileFormat, setExportFileFormat] = useState<ExportFileFormat>("wav");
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
  const previewUrlRef = useRef<string | null>(null);
  // Bumped on every play/stop so a slow file read cannot start a superseded preview.
  const previewRequestRef = useRef(0);
  const releasePreviewAudio = () => {
    audioRef.current?.pause();
    audioRef.current = null;
    if (previewUrlRef.current) {
      URL.revokeObjectURL(previewUrlRef.current);
      previewUrlRef.current = null;
    }
  };
  const stopPreview = () => {
    previewRequestRef.current += 1;
    releasePreviewAudio();
    setPlayingPreview(null);
  };
  const playFilePreview = async (path: string) => {
    stopPreview();
    const request = previewRequestRef.current;
    setPlayingPreview(path);
    try {
      // The webview has no asset-protocol scope; read the bytes over IPC and play a blob URL.
      const bytes = await invoke<ArrayBuffer>("read_audio_preview", { path });
      if (previewRequestRef.current !== request) return;
      const url = URL.createObjectURL(new Blob([bytes], { type: previewMimeType(path) }));
      const audio = new Audio(url);
      audioRef.current = audio;
      previewUrlRef.current = url;
      const finishPreview = () => {
        if (previewRequestRef.current !== request) return;
        stopPreview();
      };
      audio.onended = finishPreview;
      audio.onerror = () => {
        console.error("Audio playback error:", audio.error?.message ?? audio.error?.code);
        finishPreview();
      };
      await audio.play();
    } catch (e) {
      console.error("Failed to play preview:", e);
      if (previewRequestRef.current === request) stopPreview();
    }
  };
  const togglePreview = (path: string) => {
    if (playingPreview === path) stopPreview();
    else void playFilePreview(path);
  };
  useEffect(() => releasePreviewAudio, []);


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

  const [syncRetrying, setSyncRetrying] = useState(false);
  const retrySync = useCallback(() => {
    setSyncRetrying(true);
    void Promise.resolve(resyncRef.current!.requestResync("manual")).finally(() => setSyncRetrying(false));
  }, []);

  const refreshExpensiveMetadata = useCallback(async () => {
    const [parameters, catalog] = await Promise.all([
      invoke<ParameterMetadata[]>("get_parameter_metadata").catch(() => null),
      invoke<PluginCatalogSnapshot>("get_plugin_catalog").catch(() => null),
    ]);
    if (parameters !== null) setParameterMetadata(parameters);
    if (catalog !== null && catalog.plugins) setPluginNames(catalog.plugins);
  }, []);

  useEffect(() => {
    if (pluginCatalogVersion !== undefined) void refreshExpensiveMetadata();
  }, [pluginCatalogVersion, refreshExpensiveMetadata]);

  useEffect(() => {
    if (!pluginCatalogScanActive) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const poll = async () => {
      const status = await invoke<PluginScanStatus>("get_plugin_scan_status").catch(() => null);
      if (cancelled) return;
      if (status?.worker_running || status?.phase === "scanning") {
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

  const refreshProductionSnapshot = useCallback(async () => {
    const project = await invoke<DesktopStateType>("query_state");
    resyncRef.current!.applySnapshot(
      { revision: project.revision, project },
      { allowSameRevision: true },
    );
  }, []);

  // Legacy directory-form projects (old macOS packages, folder projects) keep working in
  // place; the palette offers an explicit, non-destructive copy as a single file (ADR 0108).
  const [projectIsDirectory, setProjectIsDirectory] = useState(false);
  const storageProjectPath = ui.project?.project_path;
  useEffect(() => {
    let cancelled = false;
    if (!storageProjectPath) {
      setProjectIsDirectory(false);
      return undefined;
    }
    void (async () => {
      try {
        const storage = await invoke<{ form: "single_file" | "directory" }>("get_project_storage");
        if (!cancelled) setProjectIsDirectory(storage.form === "directory");
      } catch {
        if (!cancelled) setProjectIsDirectory(false);
      }
    })();
    return () => { cancelled = true; };
  }, [storageProjectPath]);
  const convertToSingleFile = useCallback(async () => {
    try {
      const result = await invoke<{ cancelled: boolean; path?: string }>("convert_project_to_single_file");
      if (result.cancelled || !result.path) return;
      setTemplateNotice(t("project.convertedToSingleFile", { path: result.path }));
      setTimeout(() => setTemplateNotice(null), 12000);
    } catch (error) {
      setTemplateNotice(String(error));
    }
  }, [t]);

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
      setLibraryOpen(true);
    }
  }, [revealContextPanel, setLibraryOpen]);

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
        config: { ...normalizeExportOptions(exportConfig, exportFileFormat), output_path: withExportExtension(exportConfig.output_path, exportFileFormat) },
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
  }, [exportConfig, exportFileFormat]);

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

  // A stopped take whose revision check failed stays pending (recording false, owner kept).
  // Only stop_recording can commit or discard it; start_recording is rejected while it exists.
  const recordingTakePending = !ui.project?.recording.recording && Boolean(ui.project?.recording.recording_session_id);
  const toggleRecording = useCallback(async () => {
    if (isCaptureActive && !ui.project?.recording.recording) return;
    if (recordingTakePending) {
      await run(() => invoke("stop_recording"));
      return;
    }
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
  }, [run, recordingTakePending, ui.project?.recording.recording, ui.project?.recording.armed_track, ui.project?.recording.input_source, ui.project?.recording.count_in_bars, isCaptureActive, recordTargetTrack, t]);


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
    (plugin: PluginCatalogEntry, forceNewTrack = false) => {
      const currentSelectedTrack = tracks.find((track) => track.track_id === selectedTrackId) ?? null;
      if (!canInsertCatalogPlugin(plugin, currentSelectedTrack, tracks)) return;
      const instanceId = crypto.randomUUID();

      if (plugin.role === "instrument") {
        if (!forceNewTrack && currentSelectedTrack && currentSelectedTrack.kind === "midi") {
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
      // Test-only: expose an explicit resume trigger.
      installTestHooks((reason) => void resyncRef.current!.requestResync(reason));
    })().catch((error) => {
      if (!cancelled) dispatch({ type: "error", error: errorMessage(error) });
    });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refresh, refreshExpensiveMetadata]);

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

  const [meteringVisible, setMeteringVisible] = useState(() => typeof document === "undefined" || !document.hidden);
  useEffect(() => {
    const updateVisibility = () => setMeteringVisible(!document.hidden);
    document.addEventListener("visibilitychange", updateVisibility);
    return () => document.removeEventListener("visibilitychange", updateVisibility);
  }, []);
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
        intervalMs: 33,
        enabled: meteringVisible,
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
  }, [meteringVisible]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest('[role="dialog"][aria-modal="true"]')) return;
      const editing = target?.matches("input:not([type='range']), textarea, select, [contenteditable='true']") ?? false;
      const isCmdOrCtrl = event.metaKey || event.ctrlKey;
      if (!event.isComposing && isPrimaryShortcut(event, "f")) {
        event.preventDefault();
        setLibraryOpen(true);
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
  }, [controlTransport, run, saveProject, ui.transport, ui.project?.transport, toggleRecording, selectedTrackId, tracks, applyBatch, toggleLoop, refresh, isExporting, isCaptureActive, openSettings, browserOpen, setLibraryOpen]);

  const pendingDrafts = ui.drafts.filter((draft) => draft.status === "pending");
  const visiblePendingDrafts = useMemo(
    () => selectParallelProposalDrafts(pendingDrafts),
    [pendingDrafts],
  );
  const inactiveDrafts = ui.drafts.filter((draft) => draft.status !== "pending");
  const showTechnicalDetails = appSettings?.general.terminology_mode === "technical";
  const orphanPendingDrafts = visiblePendingDrafts.filter((draft) => !chatMessages.some((message) => message.draftId === draft.draft_id));

  const renderProposalCard = (draft: Draft) => (
                <article
                  className="proposal-card"
                  key={draft.draft_id}
                  data-proposal-branch={proposalBranchKey(draft)}
                  data-proposal-id={draft.draft_id}
                >
                  <div className="proposal-meta">
                    <span>{t("partner.sourceAi")}</span>
                    {draft.destructive && <b>{t("partner.destructive")}</b>}
                  </div>
                  <h3>{draft.label}</h3>
                  <div className={`ai-execution-status status-${draft.execution_status}`} role="status">
                    <strong>{executionStatusLabel(draft.execution_status, t)}</strong>
                    <span>{t("aiDock.target")}: {draft.scope_summary}</span>
                  </div>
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
                      {previews[draft.draft_id].fidelity.status !== "full" && (
                        <p>{t("partner.fidelityWarning")}</p>
                      )}
                      <span>
                        {t("partner.previewDelta", {
                          lufs: formatSignedDb(previews[draft.draft_id].delta.integrated_lufs, t("common.na")),
                          peak: formatSignedDb(previews[draft.draft_id].delta.true_peak_dbtp, t("common.na")),
                        })}
                      </span>
                      {(previews[draft.draft_id].proposed.analysis.loudness?.true_peak_dbtp ?? -Infinity) >= 0 && (
                        <p role="alert" className="error-text">
                          {t("partner.clipWarning", { value: (previews[draft.draft_id].proposed.analysis.loudness?.true_peak_dbtp ?? 0).toFixed(2) })}
                        </p>
                      )}
                    </div>
                  )}
                  <details className="proposal-more">
                    <summary>{t("partner.moreDetails")}</summary>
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
                  {draft.analysis_before && draft.analysis_after && (
                    <details className="analysis-diff">
                      <summary>{t("partner.analysisTitle")}</summary>
                        <table className="analysis-table">
                        <thead>
                          <tr>
                            <th className="num-left">{t("partner.analysisHeaderMetric")}</th>
                            <th>{t("partner.analysisHeaderBefore")}</th>
                            <th>{t("partner.analysisHeaderAfter")}</th>
                            <th>{t("partner.analysisHeaderDelta")}</th>
                          </tr>
                        </thead>
                        <tbody>
                          <tr>
                            <td className="num-left">{t("partner.metricLoudness")}</td>
                            <td>{draft.analysis_before.loudness?.integrated_lufs?.toFixed(2) ?? t("common.na")}</td>
                            <td>{draft.analysis_after.loudness?.integrated_lufs?.toFixed(2) ?? t("common.na")}</td>
                            <td className={((draft.analysis_after.loudness?.integrated_lufs ?? 0) - (draft.analysis_before.loudness?.integrated_lufs ?? 0)) >= 0 ? "delta-up" : "delta-down"}>
                              {((draft.analysis_after.loudness?.integrated_lufs ?? 0) - (draft.analysis_before.loudness?.integrated_lufs ?? 0)).toFixed(2)}
                            </td>
                          </tr>
                          <tr>
                            <td className="num-left">{t("partner.metricCentroid")}</td>
                            <td>{draft.analysis_before.spectrum?.centroid_hz?.toFixed(1) ?? t("common.na")}</td>
                            <td>{draft.analysis_after.spectrum?.centroid_hz?.toFixed(1) ?? t("common.na")}</td>
                            <td>
                              {((draft.analysis_after.spectrum?.centroid_hz ?? 0) - (draft.analysis_before.spectrum?.centroid_hz ?? 0)).toFixed(1)}
                            </td>
                          </tr>
                        </tbody>
                      </table>
                    </details>
                  )}
                  {draft.parent && (
                    <div className="lineage-map">
                      <strong>{t("partner.lineage")}</strong>
                      <span>{t("partner.lineageBase", { id: draft.parent.slice(0, 8) })}</span>
                      <Icon name="arrowRight" />
                      <span className="lineage-route">
                        {draft.routing === "replace" ? t("partner.lineageReplace") : draft.routing === "extend" ? t("partner.lineageExtend") : draft.routing === "adjust" ? t("partner.lineageAdjust") : draft.routing}
                      </span>
                      <Icon name="arrowRight" />
                      <strong>{t("partner.lineageCurrent")}</strong>
                    </div>
                  )}
                  <div className="refine-form">
                    <strong className="refine-title">{t("partner.refineTitle")}</strong>
                    <div className="refine-row">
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
                    {refineProgressByDraft[draft.draft_id] && (
                      <RefineProgress progress={refineProgressByDraft[draft.draft_id]} onCancel={() => void cancelRefine(refineProgressByDraft[draft.draft_id])} />
                    )}
                    <small className="refine-routing-hint">
                      {(refineRouting[draft.draft_id] ?? (canUseAdjustRouting(draft.plan) ? "adjust" : "replace")) === "extend"
                        ? t("partner.refineExtendHint")
                        : (refineRouting[draft.draft_id] ?? (canUseAdjustRouting(draft.plan) ? "adjust" : "replace")) === "replace"
                        ? t("partner.refineReplaceHint")
                        : t("partner.refineAdjustHint")}
                    </small>
                  </div>
  <button
                      className="secondary"
                      onClick={() => void run(async () => {
                        await invoke("cancel_draft", { draftId: draft.draft_id });
                        await refreshDraftProjection();
                      }, false)}
                    >{t("partner.discardDraft")}</button>
                  </details>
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
                          {t("partner.loudnessMatch")}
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
                      disabled={ui.busy}
                      aria-busy={ui.busy}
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
                  </div>
                </article>
  );

  const draftPreviewContextRef = useRef<AudioContext | null>(null);
  useEffect(() => () => closeAudioContext(draftPreviewContextRef.current), []);
  const playPreview = useCallback(
    async (draftId: string, target: "base" | "proposed") => {
      const comparison = previews[draftId];
      const preview = comparison?.[target];
      if (!comparison || !preview) return;
      // Create and resume the context inside the click: WebKit keeps contexts created
      // after an await suspended. Starting A or B replaces the previous comparison.
      closeAudioContext(draftPreviewContextRef.current);
      const context = new AudioContext({ sampleRate: ui.project?.sample_rate });
      draftPreviewContextRef.current = context;
      const release = () => {
        if (draftPreviewContextRef.current === context) draftPreviewContextRef.current = null;
        closeAudioContext(context);
      };
      try {
        await context.resume();
        const payload = await invoke<ArrayBuffer | Uint8Array | number[]>("get_preview_audio", {
          draftId,
          target,
          range: preview.range,
        });
        if (draftPreviewContextRef.current !== context) return;
        const audio = decodePreviewPcm(payload);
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
        source.addEventListener("ended", release);
        source.start();
      } catch (error) {
        release();
        dispatch({ type: "error", error: errorMessage(error) });
      }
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

  const previewSendGain = (source: string, destination: string, gain: number, sourceOutput?: PluginBusPort | null, destinationInput?: PluginBusPort | null) => {
    setSendsDraft(current => ({
      ...current,
      [sendRouteKey(source, destination, sourceOutput, destinationInput)]: gain,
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
      delete next[sendRouteKey(source, destination, source_output, destination_input)];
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

  const cancelSendGain = (source: string, destination: string, sourceOutput?: PluginBusPort | null, destinationInput?: PluginBusPort | null) => {
    setSendsDraft(current => {
      const next = { ...current };
      delete next[sendRouteKey(source, destination, sourceOutput, destinationInput)];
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
  // Tabs that cannot work in the current context are hidden rather than shown disabled. The
  // requested tab is remembered, but the visible one falls back to the first available tab.
  const availableBottomTabs = availableBottomTabsFor({
    hasTracks: tracks.length > 0,
    hasSelectedTrack: !!selectedTrack,
    selectedClipIsMidi: selectedClip?.clip.content.type === "midi",
    hasSelectedClip: !!selectedClip,
  });
  const activeBottomTab = resolveBottomTab(bottomTab, availableBottomTabs);
  useEffect(() => {
    const target = pendingPluginHealthTargetRef.current;
    if (!target || activeBottomTab !== "mixer" || selectedTrack?.track_id !== target.trackId) return;
    const card = pluginHealthCardsRef.current.get(target.effectId);
    if (!card) return;
    pendingPluginHealthTargetRef.current = null;
    document.querySelector<HTMLElement>(".track-header.selected")?.scrollIntoView?.({ block: "center", inline: "nearest" });
    card.scrollIntoView?.({ behavior: "smooth", block: "nearest", inline: "nearest" });
    pluginHealthRetryButtonsRef.current.get(target.effectId)?.focus({ preventScroll: true });
  }, [activeBottomTab, selectedTrack?.track_id, selectedTrack?.effects]);
  const hasAiSelection = Boolean(selectedClip || selectedTrack);
  const effectiveAiScopeMode: AiScopeMode = aiScopeMode === "selection" && hasAiSelection ? "selection" : "project";
  const aiScope = resolveAiScope(effectiveAiScopeMode, {
    trackId: selectedClip?.track.track_id ?? selectedTrack?.track_id,
    clipId: selectedClip?.clip.clip_id,
  });
  const aiTargetTrack = aiScope.trackId ? tracks.find((track) => track.track_id === aiScope.trackId) ?? null : null;
  const aiTargetLabel = aiScope.clipId && selectedClip && ui.project
    ? `${selectedClip.track.name} · ${clipBarLabel(selectedClip.clip, songMap(ui.project).timebase, t)}`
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

    const requestId = crypto.randomUUID();
    setAiError(null);
    dispatch({ type: "error", error: null });
    setRefiningDraftIds((current) => new Set(current).add(draft.draft_id));
    setRefineProgressByDraft((current) => ({ ...current, [draft.draft_id]: startRefineProgress(requestId, draft.draft_id, Date.now()) }));
    // Not `run()`: it would disable the whole UI behind the global busy flag (the cancel button must
    // stay usable) and report a failure on its own, next to the generic refine message.
    try {
      const result = await invoke<{ draft_id: string }>("refine_ai_draft", {
        parentDraftId: draft.draft_id,
        routing,
        feedback: instruction,
        requestId,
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
    } catch (error) {
      const reason = errorMessage(error);
      setAiError(isCancelledError(reason) ? t("partner.refineCancelled") : t("partner.refineFailedReason", { reason }));
    } finally {
      setRefiningDraftIds((current) => {
        const next = new Set(current);
        next.delete(draft.draft_id);
        return next;
      });
      setRefineProgressByDraft((current) => {
        const { [draft.draft_id]: _finished, ...rest } = current;
        return rest;
      });
    }
  };

  const cancelRefine = async (progress: RefineProgressState) => {
    try {
      await invoke("cancel_ai_request", { requestId: progress.requestId });
    } catch (err) {
      console.error("Failed to cancel refinement:", err);
    }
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
    const scopeStr = aiScope.clipId && selectedClip && ui.project
      ? clipBarLabel(selectedClip.clip, songMap(ui.project).timebase, t)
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

    // A failed attempt leaves its activity log as a reply with no text after
    // the user's message. Retrying reuses that message and replaces the failed
    // attempt with the new one; the conversation record keeps the failure.
    let lastUserIndex = chatMessages.length - 1;
    while (lastUserIndex >= 0 && chatMessages[lastUserIndex].role !== "user") lastUserIndex -= 1;
    const reuseLastUserMessage = retry
      && lastUserIndex >= 0
      && chatMessages[lastUserIndex].content === prompt
      && chatMessages.slice(lastUserIndex + 1).every((message) => message.role === "model" && !message.content);
    const nextMessages = reuseLastUserMessage
      ? chatMessages.slice(0, lastUserIndex + 1)
      : [...chatMessages, newUserMsg];
    setChatMessages(nextMessages);
    setAiPrompt("");
    if (aiPromptRef.current) aiPromptRef.current.style.height = "";
    setLastPrompt(prompt);
    chatScrollRef.current.follow = true;
    setAiGenerating(true);
    setAiProgressPlan([]);
    setAiProgressSummary("");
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
      activity: emptyActivity(reqId),
    }]);

    try {
      // Earlier failed attempts keep only their activity log; they carry no text for the model.
      const apiMessages = nextMessages
        .filter((m) => m.role === "user" || m.content)
        .map((m) => ({
          role: m.role,
          content: m.content,
        }));

      interface ChatAiResult {
        response: { text: string; proposed_batch: unknown };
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
        scopeTrackId: aiScope.trackId,
        scopeClipId: aiScope.clipId,
      });

      if (!aiRequestGateRef.current.isCurrent(reqId)) return;

      const modelMsg: ChatMessage = {
        id: `assistant-${reqId}`,
        role: "model",
        content: localizedRouterFallback(res.route, t) ?? res.response.text,
        provider,
        scope: scopeStr,
        draftId: res.draft_id,
        route: res.route,
        streaming: false,
        sourcePrompt: prompt,
        proposalStatus: res.proposal_status,
        validationErrors: res.validation_errors,
        planArtifacts: res.plan_artifacts ?? [],
      };

      const productionArtifact = (res.plan_artifacts ?? []).find((artifact) => artifact.stage === "production_session");
      const productionContent = productionArtifact?.content;
      if (productionContent !== null && typeof productionContent === "object" && !Array.isArray(productionContent)
        && "session_id" in productionContent && typeof productionContent.session_id === "string") {
        modelMsg.productionSessionId = productionContent.session_id;
      }

      setChatMessages((prev) => prev.map((message) => message.id === modelMsg.id
        ? { ...modelMsg, activity: finalizeActivity(message.activity) }
        : message));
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
        const activity = finalizeActivity(message.activity);
        return message.content || activity?.entries.length ? [{ ...message, streaming: false, activity }] : [];
      }));
    } finally {
      if (aiRequestGateRef.current.finish(reqId)) {
        setAiGenerating(false);
        setProductionRefreshToken((value) => value + 1);
      }
    }
  };

  const resumeLatestSemanticLoopSearch = useCallback(async () => {
    let query = browserQueryRef.current.trim();
    if (!query || !loopLibraryActiveRef.current) return;
    const intentEpoch = loopSearchIntentEpoch.current;
    const lifecycleEpoch = loopLibraryLifecycleEpoch.current;
    // Search runs during indexing too; loops vectorized so far are ranked by sound.
    await pollLoopIndexStatus();
    query = browserQueryRef.current.trim();
    if (
      !query
      || !loopLibraryActiveRef.current
      || loopSearchIntentEpoch.current !== intentEpoch
      || loopLibraryLifecycleEpoch.current !== lifecycleEpoch
    ) return;
    searchLoops(query);
  }, [pollLoopIndexStatus, searchLoops]);

  const addLoopFolder = async () => {
    try {
      const settingsBefore = await invoke<AppSettings>("get_app_settings");
      const entries = await invoke<LoopEntry[]>("add_loop_folder");
      const settingsAfter = await invoke<AppSettings>("get_app_settings");
      setLoopEntries(entries);
      setAppSettings(settingsAfter);
      const foldersBefore = new Set(settingsBefore.library.loop_folders);
      const foldersAfter = new Set(settingsAfter.library.loop_folders);
      const foldersChanged = foldersBefore.size !== foldersAfter.size
        || [...foldersBefore].some((folder) => !foldersAfter.has(folder));
      if (!foldersChanged) return;
      invalidateLoopSearch();
      await resumeLatestSemanticLoopSearch();
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    }
  };
  const refreshLoopIndex = useCallback(async () => {
    if (loopIndexRefreshActiveRef.current) return;
    loopIndexRefreshActiveRef.current = true;
    setLoopIndexRefreshBusy(true);
    try {
      await invoke("refresh_loop_library_index");
      setLoopEntries(await invoke<LoopEntry[]>("list_loop_library"));
      invalidateLoopSearch();
      await resumeLatestSemanticLoopSearch();
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    } finally {
      loopIndexRefreshActiveRef.current = false;
      setLoopIndexRefreshBusy(false);
    }
  }, [invalidateLoopSearch, resumeLatestSemanticLoopSearch]);
  const removeLoopFolder = useCallback(async (folder: string) => {
    if (loopIndexRefreshActiveRef.current) return;
    loopIndexRefreshActiveRef.current = true;
    setLoopIndexRefreshBusy(true);
    try {
      const entries = await invoke<LoopEntry[]>("remove_loop_folder", { folder });
      setLoopEntries(entries);
      setAppSettings(await invoke<AppSettings>("get_app_settings"));
      invalidateLoopSearch();
      await resumeLatestSemanticLoopSearch();
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    } finally {
      loopIndexRefreshActiveRef.current = false;
      setLoopIndexRefreshBusy(false);
    }
  }, [invalidateLoopSearch, resumeLatestSemanticLoopSearch]);
  const normalizedBrowserQuery = browserQuery.trim().toLocaleLowerCase();
  const loopIndexRefreshFailed = loopIndexStatus?.retry_pending === true
    && loopIndexStatus.last_error === "index_refresh_failed: loop library refresh failed";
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
  const cannotSwitchProject = ui.busy || isExporting || isCaptureActive || !!importActivity || aiGenerating || !!ui.project?.recording.recording || recordingTakePending;
  const paletteCommands = [
    paletteItem("transport", isPlaying ? "transport.stop" : "transport.play", isPlaying ? "stop" : "play", () => void controlTransport(isPlaying ? "stop" : "play"), { shortcut: shortcutHint("play") }),
    paletteItem("transport", "transport.record", "record", () => void toggleRecording(), { shortcut: shortcutHint("record"), disabled: !ui.project?.recording.recording && !recordingTakePending && !recordTargetTrack }),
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
    paletteItem("view", browserOpen ? "cmd.hideLibraryBrowser" : "cmd.showLibraryBrowser", "sidebar", () => setLibraryOpen(!browserOpen), { shortcut: shortcutHint("browser") }),
    paletteItem("view", "shortcuts.title", "keyboard", () => setShowShortcutsHelp(true), { shortcut: shortcutHint("help") }),
    paletteItem("app", "hub.backToHub", "home", () => { if (!cannotSwitchProject) void run(() => invoke("return_to_startup_hub")); }, { disabled: cannotSwitchProject }),
    paletteItem("app", "cmd.saveProject", "save", () => void saveProject(), { shortcut: shortcutHint("save") }),
    ...(projectIsDirectory ? [paletteItem("app", "cmd.convertToSingleFile", "save", () => void convertToSingleFile())] : []),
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
  nativeMenuActions.current = {
    "project.return_to_hub": () => { if (!cannotSwitchProject) void run(() => invoke("return_to_startup_hub")); },
    "project.new": () => { if (!cannotSwitchProject) void run(() => invoke("return_to_startup_hub")); },
    "project.open": () => { if (!cannotSwitchProject) void run(() => invoke("return_to_startup_hub")); },
    "project.save": () => { if (!ui.busy) void saveProject(); },
    "edit.undo": () => { if (!ui.busy && ui.project?.can_undo) void run(() => invoke("undo")); },
    "edit.redo": () => { if (!ui.busy && ui.project?.can_redo) void run(() => invoke("redo")); },
    "transport.play": () => { if (!ui.busy) void controlTransport(transport?.playing ? "stop" : "play"); },
    "transport.stop": () => { void controlTransport("stop"); },
    "transport.record": () => { if (!ui.busy) void toggleRecording(); },
    "view.toggle_left_sidebar": () => setLibraryOpen(!browserOpen),
    "view.toggle_right_sidebar": () => contextDockVisible ? closeContext() : revealContextPanel(contextTab),
    "view.toggle_bottom_panel": () => setBottomOpen(open => !open),
    "view.partner": () => revealContextPanel("partner"),
    "view.settings": () => { void openSettings(); },
    "help.shortcuts": () => setShowShortcutsHelp(true),
  };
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
          <button onClick={() => window.location.reload()} className="retry-button loading-retry">
            {t("error.retry")}
          </button>
        )}
      </main>
    );
  }

  const contextDockVisible = contextOpen && !(browserOpen && isNarrow);
  const contextAvailableWidth = windowWidth - (browserOpen ? browserWidth + 8 : 0);
  const displayedContextWidth = constrainContextWidth(contextWidth, contextAvailableWidth);
  const displayedContextMaxWidth = constrainContextWidth(600, contextAvailableWidth);
  const columns = `${browserOpen ? `${browserWidth}px 8px` : "0px 0px"} minmax(0, 1fr) ${contextDockVisible ? `8px ${displayedContextWidth}px` : "0px 0px"}`;
  const showLeftResizer = browserOpen;
  const showRightResizer = contextDockVisible;
  const sections = songMap(ui.project).sections;
  const visibleSectionId = sections.some(section => section.id === selectedSectionId) ? selectedSectionId : null;
  const selectSection = (section: SongSection | null) => {
    setSelectedSectionId(section?.id ?? null);
    void applySectionSelection(section, {
      applyBatch: batch => applyBatch(batch, "ui", "command.set_loop_region", ui.project?.revision),
      seek: sample => invoke("transport_control", { action: { action: "seek", sample } }).catch(error => dispatch({ type: "error", error: errorMessage(error) })),
      focusRange: (start, end) => timelineRef.current?.focusRange(start, end),
      fit: () => timelineRef.current?.fit(),
      label: target => t("cmd.loopSection", { name: target.name }),
      canMove: !isCaptureActive && !ui.project?.recording.recording,
    });
  };
  const detailVisible = bottomOpen && activeBottomTab !== null;

  return (
    <main
      className={`app-shell song-map-shell detail-${bottomOpen && activeBottomTab ? activeBottomTab : "hidden"} profile-${layoutProfile}${contextDockVisible ? " context-open" : " context-closed"}${browserOpen ? " browser-open" : " browser-closed"}`}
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
          <button type="button" className="pane-close-btn icon-button" aria-label={t("browser.close")} title={t("browser.close")} onClick={() => { setBrowserOpen(false); browserToggleRef.current?.focus(); }}><Icon name="sidebarClose" /></button>
          <label className="search-field">
            <Icon name="search" />
            <input
              ref={browserSearchRef}
              type="search"
              aria-label={t("browser.searchPlaceholder")}
              value={browserQuery}
              onChange={(event) => updateBrowserQuery(event.target.value)}
              placeholder={t("browser.searchPlaceholder")}
            />
            {browserQuery ? <button type="button" className="browser-search-clear" aria-label={t("plugins.clearSearch")} onClick={() => { updateBrowserQuery(""); browserSearchRef.current?.focus(); }}><Icon name="close" size={14} /></button> : <kbd>{primaryShortcutLabel("F")}</kbd>}
          </label>
        </div>
        <PanelTabs<typeof browserTab> className="browser-tabs" label={t("browser.categoriesAriaLabel")} idPrefix="browser"
          active={browserTab} onSelect={setBrowserTab} controls="browser-results" tabs={[
            { id: "add", label: t("browser.add") }, { id: "project", label: t("browser.tabProject") },
            { id: "loops", label: t("browser.loops") }, { id: "sections", label: t("song.sections") },
          ]} />
        <div id="browser-results" className="browser-tree" role="tabpanel" aria-labelledby={`browser-tab-${browserTab}`} aria-label={browserTab === "add" ? t("browser.add") : browserTab === "project" ? t("browser.tabProject") : browserTab === "sections" ? t("song.sections") : t("browser.loops")}>
          {browserTab === "sections" && <SectionNavigator project={ui.project} selectedId={visibleSectionId} onSelect={selectSection} busy={ui.busy}
            onAdd={name => applyBatch({ label: t("cmd.addSectionNamed", { name }), commands: [{ kind: "add_marker", payload: { marker_id: crypto.randomUUID(), name, position: { type: "absolute", start: transport?.position_sample ?? 0 } } }] })} />}
          {browserTab === "add" && <>
          <p className="tree-label">{t("browser.addToProject")}</p>
          <p className="browser-target-hint">{t(!forceNewInstrumentTrack && selectedTrack?.kind === "midi" ? "browser.instrumentTargetSelected" : "browser.instrumentTargetNew", { name: selectedTrack?.name ?? "" })}</p>
          <p className="browser-target-hint">{t(selectedTrack?.kind === "audio" ? "browser.audioTargetSelected" : "browser.audioTargetNew", { name: selectedTrack?.name ?? "" })}</p>
          <p className="browser-target-hint">{t("tabs.device")} → {selectedTrack?.name ?? tracks[0]?.name ?? t("track.selectTrackPrompt")}</p>
          {selectedTrack?.kind === "midi" && <label className="instrument-destination">{t("browser.instrumentDestination")}
            <select value={forceNewInstrumentTrack ? "new" : "selected"} onChange={event => setForceNewInstrumentTrack(event.target.value === "new")}>
              <option value="selected">{t("browser.instrumentTargetSelected", { name: selectedTrack.name })}</option>
              <option value="new">{t("browser.instrumentTargetNew")}</option>
            </select>
          </label>}
          <div className="add-surface" aria-label={t("browser.addToProject")}>
            <button onClick={() => void startRecordingFromEmpty()}><Icon name="record" /><strong>{t("browser.record")}</strong></button>
            <button onClick={() => void chooseAndImportAudio()}><Icon name="fileAudio" /><strong>{t("browser.file")}</strong></button>
            <InstrumentCatalogPicker
              ariaLabel={t("device.instrumentBrowser")}
              builtinEntries={builtinInstruments}
              catalog={pluginNames}
              trigger={<><Icon name="instrument" /><strong>{t("browser.instrument")}</strong></>}
              onInsert={plugin => handleInsertPluginFromCatalog(plugin, forceNewInstrumentTrack)}
            />
            <button onClick={() => setBrowserTab("loops")}><Icon name="loop" /><strong>{t("browser.loops")}</strong></button>
          </div>
          <p className="tree-label">{t("browser.previewTitle")}</p>
          <div className="preview-list">
            <div className="preview-toolbar">
              <button 
                className="button-sm preview-add"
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
              >
                <Icon name="plus" /> {t("browser.previewAdd")}
              </button>
              {recentFiles.length > 0 && (
                <button 
                  className="button-sm preview-clear"
                  onClick={clearRecentFiles}
                >
                  {t("browser.previewClear")}
                </button>
              )}
            </div>
            
            {filteredRecentFiles.length === 0 ? (
              <p className="preview-empty">{t("browser.previewNoFiles")}</p>
            ) : (
              <div className="preview-files">
                {filteredRecentFiles.map((file) => {
                  const parts = file.split(/[/\\]/);
                  const name = parts[parts.length - 1];
                  const isSelected = selectedPreviewFile === file;
                  const isPlaying = playingPreview === file;
                  return (
                    <div
                      key={file}
                      className={`preview-file${isSelected ? " selected" : ""}`}
                      onClick={() => setSelectedPreviewFile(file)}
                    >
                      <span title={file} className="preview-file-name">
                        {name}
                      </span>
                      <div className="preview-file-actions">
                        {isPlaying ? (
                          <button
                            className="preview-stop"
                            aria-label={t("browser.previewStop")} onClick={(e) => { e.stopPropagation(); stopPreview(); }}
                          >
                            <Icon name="stop" />
                          </button>
                        ) : (
                          <button
                            className="preview-play"
                            aria-label={t("browser.previewPlay")} onClick={(e) => { e.stopPropagation(); setSelectedPreviewFile(file); void playFilePreview(file); }}
                          >
                            <Icon name="play" />
                          </button>
                        )}
                        <button
                          className="preview-remove"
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
              <div className="preview-import">
                <button
                  className="preview-import-button"
                  disabled={ui.busy || !!importActivity}
                  onClick={() => {
                    const target = selectedTrack?.kind === "audio" ? selectedTrack.track_id : null;
                    void importFiles([selectedPreviewFile], target, transport?.position_sample ?? 0);
                  }}
                >
                  {t("app.importToTrack")}
                </button>
              </div>
            )}
          </div>

          <BrowserPluginResults
            catalog={pluginNames}
            query={browserQuery}
            canInsert={(plugin) => canInsertCatalogPlugin(plugin, selectedTrack, tracks)}
            onInsert={plugin => handleInsertPluginFromCatalog(plugin, forceNewInstrumentTrack)}
          />
          {normalizedBrowserQuery && filterCatalogPlugins(pluginNames, browserQuery).length === 0 && <p className="browser-empty-state" role="status">{t("browser.noMatches")}</p>}
          </>}
          {browserTab === "loops" && <>
            <p className="tree-label">{t("browser.loopLibrary")}</p>
            {loopEntries.length > 0 && <button className="browser-folder-add" disabled={ui.busy} onClick={() => void addLoopFolder()}><Icon name="folderOpen" />{t("browser.chooseLoopFolder")}</button>}
            <LoopLibrary
              entries={loopEntries}
              semanticResults={loopSearch?.query === browserQuery.trim() ? loopSearch.results : undefined}
              onSemanticSearch={searchLoops}
              semanticSearchNotice={loopSearch?.query === browserQuery.trim()
                ? loopSearch.degrade_code === "index_capacity_exceeded"
                  ? t("browser.loopIndexCapacityExceeded")
                  : loopIndexRefreshFailed
                    ? t("browser.loopIndexRefreshFailed")
                  : loopIndexStatus?.retry_pending && loopIndexStatus.last_error
                    ? t("browser.semanticRetryingFallback")
                    : !loopSearch.semantic_available
                    ? t(loopSearch.index?.indexing ? "browser.searchingLoops" : "browser.semanticUnavailable")
                    : undefined
                : loopIndexRefreshFailed
                  ? t("browser.loopIndexRefreshFailed")
                  : loopIndexStatus?.retry_pending && loopIndexStatus.last_error
                    ? t("browser.semanticRetryingFallback")
                    : undefined}
              semanticSearchBusy={loopSearchBusy !== null}
              semanticSearchPending={(loopSearch?.query === browserQuery.trim() && (loopSearch.index?.indexing === true || loopSearch.index?.retry_pending === true || loopSearch.degrade_code === "busy")) || loopIndexStatus?.indexing === true || loopIndexStatus?.retry_pending === true}
              onPollIndex={pollLoopIndexStatus}
              indexStatus={loopIndexStatus}
              onRefreshIndex={() => void refreshLoopIndex()}
              refreshIndexBusy={loopIndexRefreshBusy}
              loopFolders={appSettings?.library.loop_folders ?? []}
              onRemoveFolder={(folder) => void removeLoopFolder(folder)}
              query={browserQuery}
              playingPreview={playingPreview}
              onChooseFolder={() => void addLoopFolder()}
              onPreview={togglePreview}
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
              <span><strong>{track.name}</strong><small>{t(TRACK_KIND_KEYS[track.kind])} · {t("browser.clipsCount", { count: track.clips.length })}</small></span>
              <b>{track.effects.length}</b>
            </button>
          ))}
          </>}
        </div>
      </aside>

      <PanelSplitter orientation="vertical" label={t("browser.title")} value={browserWidth} min={150} max={400}
        className="resizer-left" hidden={!showLeftResizer} onKeyDown={handleLeftKeyDown}
        onResize={value => { const width = calculateBrowserWidth(value, contextDockVisible ? displayedContextWidth : 0, windowWidth - (contextDockVisible ? 16 : 8)); setBrowserWidth(width); localStorage.setItem("float-browser-width", String(width)); }} />

      <section className="editor-pane">
        <div className="workspace-toolbar">
        <header className="topbar">
          <div>
            <button ref={browserToggleRef} className="library-toggle" title={t("browser.title")} aria-label={t("browser.title")} aria-expanded={browserOpen} onClick={() => setLibraryOpen(!browserOpen)}><Icon name="sidebar" /><span className="sr-only">{t("browser.title")}</span></button>
            <button className="project-hub-button" title={t("hub.backToHub")} aria-label={t("hub.backToHub")} disabled={cannotSwitchProject} onClick={() => void run(() => invoke("return_to_startup_hub"))}><Icon name="home" /></button>
            <div className="brand-row"><h1>Float</h1><span role="status" title={isCaptureActive ? t("topbar.pluginStateCapturingHelp") : ui.project.plugin_state_capture_incomplete ? t("topbar.pluginStateIncompleteHelp") : ui.project.plugin_state_capture_deferred ? t("topbar.pluginStatePendingHelp") : undefined} className={`project-state${ui.project.has_unsaved_changes || ui.project.plugin_state_capture_incomplete || ui.project.plugin_state_capture_deferred ? " project-state-unsaved" : ""}`}>{isSaving || isCaptureActive ? t("app.saving") : ui.project.plugin_state_capture_incomplete ? t("topbar.pluginStateIncomplete") : ui.project.plugin_state_capture_deferred ? t("topbar.pluginStatePending") : ui.project.has_unsaved_changes ? t("topbar.unsaved") : t("topbar.saved")}</span></div>
          </div>
          <div className="topbar-actions">
            <button className="context-toggle" title={t("layout.contextPanels")} aria-label={t("layout.contextPanels")} aria-expanded={contextDockVisible} onClick={() => contextDockVisible ? closeContext() : revealContextPanel(contextTab)}><Icon name="sidebarRight" /></button>
            <button
              disabled={ui.busy}
              onClick={() => void saveProject()}
              className="save-project-button" aria-busy={isSaving} title={`${t("app.save")} (${shortcutHint("save")})`} aria-label={t("app.save")}
            >
              <Icon name="save" /><span className="sr-only">{t("app.save")}</span>
            </button>
            <button
              disabled={ui.busy || isSaving}
              onClick={() => setShowSaveTemplate(true)}
              className="save-template-button"
              title={t("app.saveAsTemplate")}
              aria-label={t("app.saveAsTemplate")}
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
              className={`transport-record recording${ui.project.recording.recording ? " active" : ""}${recordingTakePending ? " pending" : ""}`}
              disabled={(!ui.project.recording.recording && !recordingTakePending && !recordTargetTrack) || ui.busy || isCaptureActive}
              onClick={() => void toggleRecording()}
              aria-pressed={ui.project.recording.recording}
              title={isCaptureActive ? t("transport.disabledWhileSaving") : recordingTakePending ? t("transport.recordPending") : !ui.project.recording.recording && !recordTargetTrack ? t("transport.recordNeedsArm") : `${t("transport.record")} (${shortcutHint("record")})`}
              aria-describedby={isCaptureActive ? "transport-capture-status" : undefined}
            >
              <Icon name="record" /><span className="sr-only">{recordingTakePending ? t("transport.recordPending") : t("transport.record")}</span>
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
            <button
              className={`transport-metronome${transport?.metronome_enabled ? " active" : ""}`}
              disabled={ui.busy || isCaptureActive}
              onClick={() => void toggleMetronome()}
              aria-pressed={transport?.metronome_enabled ?? false} title={t("transport.metronome")}
            >
              <Icon name="metronome" /><span className="sr-only">{t("transport.metronome")}</span>
            </button>
          <TransportOptions label={t("song.tools")}>
          <div className="transport-options-popover">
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
          <TransportOptions
            className="tempo-map-popover"
            icon="tempo"
            label={ui.project.tempo_changes.length === 0 ? t("tempomap.openHint") : ui.project.tempo_changes.length === 1
              ? t("tempomap.summary", { count: ui.project.tempo_changes.length })
              : t("tempomap.summaryPlural", { count: ui.project.tempo_changes.length })}
            badge={ui.project.tempo_changes.length}
          >
            <div className="transport-options-popover tempo-map-panel">
              <strong className="tempo-map-title">{t("tempomap.title")}</strong>
            <TempoMapEditor
              meterSegments={ui.project.meter_segments}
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
            </div>
          </TransportOptions>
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



        <section className="timeline-section">
          <div className="section-heading">
            <div>
              <h2>{t("arrangement.title")}</h2>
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
              magicCommit={partnerMagic}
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

        <PanelSplitter orientation="horizontal" label={t("layout.resizerMixerEditor")} value={bottomHeight}
          min={200} max={Math.max(200, windowHeight - 300)} className="resizer-bottom" hidden={!detailVisible}
          onKeyDown={handleBottomKeyDown}
          onResize={value => { const height = clampBottomHeight(value, document.querySelector(".editor-pane")?.getBoundingClientRect().height ?? windowHeight); setBottomHeight(height); localStorage.setItem("float-bottom-height", String(height)); }}
          onDoubleClick={() => {
            // Toggle between a compact dock and a tall editing dock.
            const editorHeight = document.querySelector(".editor-pane")?.getBoundingClientRect().height ?? windowHeight;
            const tall = clampBottomHeight(Math.round(editorHeight * 0.6), editorHeight);
            const next = bottomHeight >= tall - 8 ? clampBottomHeight(PIANO_ROLL_MIN_DOCK_HEIGHT, editorHeight) : tall;
            setBottomHeight(next);
            localStorage.setItem("float-bottom-height", String(next));
          }}
          title={t("layout.resizerHint")} />

        {availableBottomTabs.length > 0 && <section className={`bottom-dock${detailVisible ? "" : " detail-empty"}`} style={{ flex: `0 1 ${detailVisible ? bottomHeight : 40}px`, height: `${detailVisible ? bottomHeight : 40}px` }}>
          <div className="dock-header">
            <PanelTabs<BottomTab> className="deck-tabs" label={t("layout.editorDetailPanels")} idPrefix="bottom"
              active={bottomOpen ? activeBottomTab : null} onSelect={openBottomTab} controls="bottom-editor-content"
              tabs={availableBottomTabs.map(id => ({ id, label: { mixer: t("tabs.mixer"), device: t("tabs.device"), piano: t("tabs.piano"), clip: t("tabs.clip") }[id] }))} />
            <button ref={bottomToggleRef} className="dock-toggle" aria-controls="bottom-editor-content" aria-expanded={bottomOpen} aria-label={t(bottomOpen ? "layout.hideEditor" : "layout.showEditor")} title={`${t(bottomOpen ? "layout.hideEditor" : "layout.showEditor")} (${shortcutHint("editor") ?? "⌘J"})`} onClick={() => setBottomOpen(open => !open)}><Icon name="panelBottom" /></button>
          </div>
          <div id="bottom-editor-content" className={`dock-content${activeBottomTab === "mixer" ? " mixer-with-chain" : ""}`} hidden={!bottomOpen}>
          {activeBottomTab === "mixer" && <div className="mixer-strips">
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
                : <button type="button" className="strip-name" title={`${track.name} (${t("mixer.renameHintKeys")})`} onDoubleClick={() => setRenamingStripId(track.track_id)} onKeyDown={event => {
                    if (event.key === "Enter" || event.key === "F2") { event.preventDefault(); event.stopPropagation(); setRenamingStripId(track.track_id); }
                  }}>{track.name}</button>}<small>{t(TRACK_KIND_KEYS[track.kind])}</small>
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
                    <SpectrumAnalyzer fluid width={140} height={80} />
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
          {activeBottomTab === "mixer" && (!selectedTrack ? <div className="dock-empty">{t("track.selectTrackPrompt")}</div> : (
            <div className="device-dock-container">
              <DeviceChain
                effects={selectedTrack.effects}
                openingEditorId={openingPluginEditorId}
                getDisplayName={(effect) => getEffectDisplayName(effect, pluginNames, t)}
                isInstrument={(effect) => isInstrumentEffect(effect, pluginNames)}
                cardRef={(id, node) => {
                  if (node) pluginHealthCardsRef.current.set(id, node);
                  else pluginHealthCardsRef.current.delete(id);
                }}
                renderHealth={(effect) => <PluginHealthIndicator healthEntry={selectedTrack.plugin_health.find(item => item.instance_id === effect.id)} />}
                renderExtras={(effect) => {
                  const health = selectedTrack.plugin_health.find(item => item.instance_id === effect.id);
                  return (
                    <>
                      {canRetryPlugin(health?.status ?? "available") && <button type="button" ref={(node) => {
                        if (node) pluginHealthRetryButtonsRef.current.set(effect.id, node);
                        else pluginHealthRetryButtonsRef.current.delete(effect.id);
                      }} onClick={() => void run(() => invoke("reinstantiate_plugins", { instanceId: effect.id }))}>{t("device.retry")}</button>}
                      {["float.comp", "float.limiter", "float.gate"].includes(effect.plugin_id.id) && <GainReductionMeter instanceId={effect.id} />}
                    </>
                  );
                }}
                onOpenEditor={(effect) => void handleOpenPluginEditor(effect.id)}
                onToggleEnabled={(effect) => void applyBatch({ label: effect.enabled ? t("cmd.bypassEffectNamed", { effect: effect.plugin_id.id }) : t("cmd.enableEffectNamed", { effect: effect.plugin_id.id }), commands: [{ kind: "set_effect_enabled", payload: { instance: effect.id, enabled: !effect.enabled } }] })}
                onRemove={(effect) => void applyBatch(makeReplaceEffectChainCommand(selectedTrack, selectedTrack.effects.filter(candidate => candidate.id !== effect.id), t("cmd.removeEffectNamed", { effect: effect.plugin_id.id })))}
                onReorder={(reordered, moved) => void applyBatch(makeReplaceEffectChainCommand(selectedTrack, reordered, t("cmd.moveEffectNamed", { effect: moved.plugin_id.id })))}
                addControls={(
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
                    )}
              />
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
          {activeBottomTab === "clip" && selectedClip && <section className="clip-detail-dock" aria-label={t("tabs.clip")}>
            <ClipPreview key={selectedClip.clip.clip_id} clip={selectedClip.clip} timebase={songMap(ui.project).timebase} />
            <ClipInspector key={`${selectedClip.clip.clip_id}-${ui.project.revision}`} clip={selectedClip.clip} trackName={selectedClip.track.name} clipLabel={clipBarLabel(selectedClip.clip, songMap(ui.project).timebase, t)} sampleRate={ui.project.sample_rate} busy={ui.busy} onApplyBatch={batch => applyBatch(batch)} />
          </section>}
          {activeBottomTab === "piano" && (selectedClip?.clip.content.type === "midi" ? (
            <PianoRoll
              clip={selectedClip.clip}
              busy={ui.busy}
              onApplyBatch={batch => applyBatch(batch)}
              playheadSample={transport?.position_sample ?? 0}
              playing={transport?.playing ?? false}
              sampleRate={ui.project.sample_rate}
              revision={ui.project.revision}
              magicCommit={partnerMagic}
              tempoBpm={ui.project.tempo_bpm}
              tempoChanges={ui.project.tempo_changes || []}
              meterSegments={ui.project.meter_segments || []}
              snapMode={snapMode}
              onSnapModeChange={setSnapMode}
              auditionInstanceId={selectedClip.track.effects.find((effect) => effect.enabled && isInstrumentEffect(effect, pluginNames))?.id ?? null}
              onAudition={(note, velocity = 96) => {
                const instanceId = selectedClip.track.effects.find((effect) => effect.enabled && isInstrumentEffect(effect, pluginNames))?.id;
                if (!instanceId) return;
                auditionSchedulerRef.current?.audition(instanceId, note, velocity);
              }}
            />
          ) : (
            <div className="dock-empty">{t("dock.selectMidiClip")}</div>
          ))}
          </div>
        </section>}
        </section>

      </section>

      <PanelSplitter orientation="vertical" label={t("layout.contextPanels")} value={displayedContextWidth} min={200} max={displayedContextMaxWidth}
        className="resizer-right" hidden={!showRightResizer} reverse onKeyDown={handleRightKeyDown}
        onResize={value => { const width = constrainContextWidth(value, windowWidth - (browserOpen ? browserWidth + 8 : 0)); if (width === displayedContextWidth) return; setContextWidth(width); localStorage.setItem("float-context-width", String(width)); }} />

      <aside className="ai-pane" aria-label={t("layout.contextPanels")} hidden={!contextDockVisible}>
        <div className="context-header">
          <h2 className="sr-only">{t(`context.tab${contextTab[0].toUpperCase()}${contextTab.slice(1)}` as "context.tabInspector" | "context.tabPartner" | "context.tabHistory" | "context.tabAnalysis")}</h2>
          <PanelTabs<typeof contextTab> className="context-tabs" label={t("layout.contextPanels")} idPrefix="context"
            active={contextTab} onSelect={setContextTab} controls={tab => `context-panel-${tab}`} tabs={[
              { id: "inspector", label: t("context.tabInspector") }, { id: "partner", label: t("context.tabPartner") },
              { id: "history", label: t("context.tabHistory") }, { id: "analysis", label: t("context.tabAnalysis") },
            ]} />
          <button type="button" className="context-close icon-button" aria-label={t("song.close")} title={t("song.close")} onClick={closeContext}><Icon name="sidebarRightClose" /></button>
        </div>
{contextTab === "analysis" && <AnalysisPanel
          revision={ui.project?.revision ?? 0}
          loop={transport ? { enabled: transport.loop_enabled, start: transport.loop_start, end: transport.loop_end } : null}
          tracks={tracks}
        />}

        {contextTab === "partner" && <section id="context-panel-partner" className="partner-panel" role="tabpanel">
          <div className="section-heading">
            <div>
              <h2>{t("partner.title")}</h2>
              <span>{appSettings?.ai?.provider ? `${appSettings.ai.provider} (${appSettings.ai.model || t("ai.noModel")})` : t("partner.notConfigured")}</span>
            </div>
            <button
              type="button"
              className={`secondary icon-button partner-magic-sound${partnerMagicSoundEnabled ? " active" : ""}`}
              aria-label={t("partner.magicSound")}
              aria-pressed={partnerMagicSoundEnabled}
              title={t("partner.magicSound")}
              onClick={() => setPartnerMagicSoundEnabled(!partnerMagicSoundEnabled)}
            ><Icon name="audio" /></button>
            <button className="secondary icon-button partner-settings-button" aria-label={t("partner.settings")} title={t("partner.settings")} onClick={() => setShowSettings(true)}>
              <Icon name="settings" />
            </button>
          </div>

          <div className="partner-content-scroll">
            {!appSettings?.ai?.provider && <div className="ai-not-configured">
              <p>{t("partner.notConfigured")}</p>
              <button className="btn-confirm" onClick={() => setShowSettings(true)}>{t("partner.btnConfigure")}</button>
            </div>}
            <>
              <div className="chat-messages-list" hidden={!appSettings?.ai?.provider && chatMessages.length === 0 && !aiGenerating && !aiError && orphanPendingDrafts.length === 0 && inactiveDrafts.length === 0} ref={attachChatViewport} tabIndex={0} onScroll={(event) => {
                const node = event.currentTarget;
                chatScrollRef.current = { top: node.scrollTop, follow: node.scrollHeight - node.clientHeight - node.scrollTop < 24 };
              }}>
              {chatMessages.length === 0 && !aiGenerating && !aiError ? (
                appSettings?.ai?.provider ? (
                  <div className="chat-empty-note">
                    <p>{t("partner.noHistory")}</p>
                    <div className="partner-suggestions" role="group" aria-label={t("partner.suggestionsLabel")}>
                      {PARTNER_SUGGESTION_KEYS.map((key) => (
                        <button key={key} type="button" className="partner-suggestion" onClick={() => {
                          setAiPrompt(t(key));
                          aiPromptRef.current?.focus();
                        }}>{t(key)}</button>
                      ))}
                    </div>
                  </div>
                ) : null
              ) : (
                <>
                  {chatMessages.map((msg) => (
                    <div key={msg.id} className={`chat-message role-${msg.role}`} data-chat-message-id={msg.id}>
                      <div className="chat-message-meta">
                        <span>{msg.role === "user" ? t("partner.roleYou") : t("partner.rolePartner")}</span>
                      </div>
                      {msg.streaming && !msg.content && !msg.activity?.entries.length ? (
                        <div className="ai-magic-wait">
                          <div className="ai-magic-wave" aria-hidden="true">
                            <span /><span /><span /><span /><span /><span /><span />
                          </div>
                          <div className="ai-magic-copy">
                            <strong role="status" aria-live="polite" aria-atomic="true">{t("partner.activityIdle")}</strong>
                            <small aria-hidden="true">{t("partner.elapsed", { seconds: aiElapsedSeconds })}</small>
                          </div>
                          {aiProgressPlan.length > 0 && <LivePartnerPlan plan={aiProgressPlan} t={t} />}
                          {aiProgressSummary && <PartnerDecisionSummary summary={aiProgressSummary} t={t} />}
                          <button className="secondary icon-button ai-wait-cancel" aria-label={t("partner.stop")} title={t("partner.stop")} onClick={cancelActiveAiRequest}><Icon name="stop" /></button>
                        </div>
                      ) : (
                        <>
                          {msg.streaming && <div className="partner-progress">
                            <span className="partner-progress-dot" aria-hidden="true" />
                            <span>{t("partner.activityHeader")}</span>
                            <small aria-hidden="true">{t("partner.elapsed", { seconds: aiElapsedSeconds })}</small>
                            <button className="secondary icon-button ai-wait-cancel" aria-label={t("partner.stop")} title={t("partner.stop")} onClick={cancelActiveAiRequest}><Icon name="stop" /></button>
                          </div>}
                          {msg.streaming && aiProgressPlan.length > 0 && <LivePartnerPlan plan={aiProgressPlan} t={t} />}
                          {msg.streaming && aiProgressSummary && <PartnerDecisionSummary summary={aiProgressSummary} t={t} />}
                          {msg.activity && <PartnerActivityTimeline activity={msg.activity} />}
                          {msg.content && <div className={`chat-message-text${msg.streaming ? " is-streaming" : ""}`}><MarkdownMessage>{msg.content}</MarkdownMessage></div>}
                        </>
                      )}
                      {msg.draftId && (() => {
                        const draft = ui.drafts.find((item) => item.draft_id === msg.draftId);
                        if (!draft) return null;
                        if (draft.status === "pending") return renderProposalCard(draft);
                        return <p className={`chat-draft-status status-${draft.status}`}><strong>{draft.label}</strong> · {t(draftStatusKey(draft.status))}</p>;
                      })()}
                      {msg.role === "model" && msg.productionSessionId && !msg.streaming && (
                        <PartnerWorkCandidates sessionId={msg.productionSessionId} revision={ui.project?.revision ?? 0} disabled={aiGenerating} refreshToken={productionRefreshToken} onStateChanged={refreshProductionSnapshot} />
                      )}
                      {msg.proposalStatus === "needs_repair" && (
                        <div className="ai-repair-card" role="status">
                          <strong>{t("partner.repairTitle")}</strong>
                          <ul>{msg.validationErrors?.map((issue) => <li key={`${issue.code}:${issue.message}`}>{issue.message}</li>)}</ul>
                          <button className="secondary" type="button" onClick={() => void submitAiPrompt(msg.sourcePrompt ?? lastPrompt, true)}>
                            {t("partner.repairRetry")}
                          </button>
                        </div>
                      )}
                      {(() => {
                        const run = partnerRun(msg.planArtifacts);
                        return run ? <PartnerRunSummary run={run} /> : null;
                      })()}
                      {(() => {
                        const candidate = preferenceCandidate(msg.planArtifacts);
                        return candidate ? <PreferenceCandidateCard key={candidate.id} candidate={candidate} /> : null;
                      })()}
                    </div>
                  ))}
                </>
              )}

              {orphanPendingDrafts.length > 0 && (
                <section className="partner-orphan-drafts" aria-label={t("partner.externalProposals")}>
                  <h3>{t("partner.externalProposals")}</h3>
                  {orphanPendingDrafts.map(renderProposalCard)}
                </section>
              )}
              {inactiveDrafts.length > 0 && (
            <details className="inactive-drafts">
              <summary>
                {t("partner.retainedDrafts", { count: inactiveDrafts.length })}
              </summary>
              <button
                className="secondary"
                onClick={() => void run(() => invoke("clean_drafts"))}
              >
                {t("partner.btnClean")}
              </button>
              {inactiveDrafts.map((draft) => (
                <article key={draft.draft_id} className="inactive-draft-row">
                  <span><strong>{draft.label}</strong><small>{t(draftStatusKey(draft.status))}</small></span>
                  {(draft.status === "outdated" || draft.status === "failed") && (
                    <button onClick={() => void run(async () => {
                      await invoke("retry_draft", { draftId: draft.draft_id });
                      await refreshDraftProjection();
                    }, false)}>{t("partner.retry")}</button>
                  )}
                </article>
              ))}
            </details>
          )}

              {aiError && (
                <div className="ai-error-container" role="alert">
                  <span className="ai-error-text"><strong>{t("partner.errorPrefix")}</strong> {aiError}</span>
                  <button className="secondary icon-button ai-retry-button" aria-label={t("partner.btnRetry")} title={t("partner.btnRetry")} onClick={() => void submitAiPrompt(lastPrompt, true)}><Icon name="refresh" /></button>
                </div>
              )}

              </div>


            </>

          {/* Proposals live inside the conversation that produced them; only proposals without an
              originating message (external MCP agents, previous sessions) are listed here. */}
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
                    <select aria-label={t("ai.scopeMode")} title={t(effectiveAiScopeMode === "selection" ? "ai.scopeSelectionOption" : "ai.scopeProjectOption")} value={effectiveAiScopeMode} onChange={(event) => setAiScopeMode(event.target.value as AiScopeMode)} disabled={aiGenerating}>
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
                      onFocus={() => { imePromptFocusedRef.current = true; }}
                      onCompositionStart={() => {
                        imeConfirmationEpochRef.current += 1;
                        imeComposingRef.current = true;
                        imeEnterStateRef.current = imeCompositionStarted();
                      }}
                      onCompositionEnd={() => {
                        imeComposingRef.current = false;
                        imeEnterStateRef.current = imePromptFocusedRef.current
                          ? imeCompositionEnded(imeEnterStateRef.current)
                          : "idle";
                        if (imeEnterStateRef.current === "awaiting-confirm") {
                          const epoch = ++imeConfirmationEpochRef.current;
                          window.setTimeout(() => {
                            if (epoch === imeConfirmationEpochRef.current) {
                              imeEnterStateRef.current = imeConfirmationTaskEnded(imeEnterStateRef.current);
                            }
                          }, IME_CONFIRM_WINDOW_MS);
                        }
                      }}
                      onBlur={() => {
                        imeConfirmationEpochRef.current += 1;
                        imePromptFocusedRef.current = false;
                        imeComposingRef.current = false;
                        imeEnterStateRef.current = "idle";
                      }}
                      onChange={(event) => {
                        setAiPrompt(event.target.value);
                        event.currentTarget.style.height = "auto";
                        event.currentTarget.style.height = `${Math.min(event.currentTarget.scrollHeight, 132)}px`;
                      }}
                      onKeyDown={(event) => {
                        if (imeComposingRef.current && event.key !== "Enter"
                          && (/^[0-9]$/.test(event.key) || event.key === " " || event.key === "ArrowDown"
                            || event.key === "ArrowUp" || event.key === "Escape" || !event.nativeEvent.isComposing)) {
                          imeEnterStateRef.current = imeCompositionInterrupted(imeEnterStateRef.current);
                        }
                        const result = handleImeEnterKeyDown(
                          imeEnterStateRef.current,
                          event.key,
                          event.shiftKey,
                          imeComposingRef.current || event.nativeEvent.isComposing,
                          event.nativeEvent.keyCode,
                        );
                        imeEnterStateRef.current = result.state;
                        if (result.suppress) {
                          event.preventDefault();
                          return;
                        }
                        if (event.key === "Enter" && !event.shiftKey && !aiGenerating) {
                          event.preventDefault();
                          void submitAiPrompt();
                        }
                      }}
                      onKeyUp={(event) => { imeEnterStateRef.current = imeEnterKeyUp(imeEnterStateRef.current, event.key); }}
                      placeholder={t("aiDock.placeholder")}
                    />
                  </label>
                  <button className="ai-send-button" type="submit" aria-label={t("partner.send")} title={t("partner.send")} disabled={ui.busy || aiGenerating || !aiPrompt.trim() || !appSettings?.ai?.provider}><Icon name="send" /></button>
                </div>
                <span className="sr-only" role="status" aria-live="polite">{aiAnnouncement}</span>
              </form>
        </section>}

        {contextTab === "inspector" && (
          <div id="context-panel-inspector" role="tabpanel" aria-labelledby="context-tab-inspector"><ContextInspector
            selection={(
              selectedTrack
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
                        terminologyMode={appSettings?.general.terminology_mode ?? "friendly"}
          /></div>
        )}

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
            {groupHistory(history).map((row) => row.kind === "single" ? renderHistoryEntry(row.entry) : (
              <details key={`group-${row.id}-${row.entries[0].history_entry_id}`} className="history-group" data-testid="history-group">
                <summary>
                  <strong>{row.label}</strong>
                  <small>{t("history.groupSummary", { count: row.entries.length })}</small>
                </summary>
                {row.entries.map(renderHistoryEntry)}
              </details>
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
                <article key={`prior-${index}-${entry.history_entry_id}`} title={`${t("history.revisionLabel", { revision: entry.revision })} · ${entry.command_kinds.join(", ")}`}>
                  <div>
                    <strong>{entry.label}</strong>
                    <span>{entry.actor === "ai" ? t("history.actorAi") : t("history.actorUser")}</span>
                  </div>
                  <small title={entry.command_kinds.join(", ")}>
                    {historyClock(entry.timestamp) ?? t("history.revisionLabel", { revision: entry.revision })}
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
            <button className="notice-action" disabled={syncRetrying} onClick={retrySync}>{syncRetrying ? t("sync.retrying") : t("sync.retry")}</button>
          </div>
        )}
        </div>
        <button type="button" className="audio-backend-status" title={backend?.detail || t("settings.tabAudio")} onClick={() => void openSettings()}>
          {t(backend?.state === "running" ? "statusbar.audioActive" : backend?.state === "transport_only" ? "statusbar.audioUnavailable" : "statusbar.audioStarting")}
        </button><span title={t("statusbar.sampleRate")}>{ui.project.sample_rate / 1000} kHz</span>
        <div className="session-activity">
          {ui.busy && !isSaving && <span role="status" className="command-activity"><ProgressIndicator label={t("app.applying")} />{t("app.applying")}</span>}
        {importActivity && <div className="import-activity" role="status" aria-live="polite">
          <ProgressIndicator label={t("import.loading")} value={importActivity.progress} />
          <div className="import-activity-header">
            <div>
              <strong>{t("import.loading")}</strong>
              <span title={importActivity.fileName}>{importActivity.fileName}</span>
              {importActivity.total > 1 && (
                <small>
                  {t("import.fileOf", { current: importActivity.current, total: importActivity.total })}
                  {completedFileCount(importActivity.current) > 0 && ` · ${t("import.filesDone", { count: completedFileCount(importActivity.current) })}`}
                </small>
              )}
              <ImportStageList stage={importActivity.stage} />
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
          {ui.project.recording.recording && <span className="recording-preview" title={`${ui.project.recording.preview_frames} smp`}>{t("statusbar.recElapsed", { time: formatRecordingElapsed(ui.project.recording.preview_frames, ui.project.sample_rate) })} · {t("statusbar.recInput", { percent: Math.round(ui.project.recording.input_level * 100) })}{ui.project.recording.received_note !== null ? ` · ${t("statusbar.recMidi", { note: noteName(ui.project.recording.received_note) })}` : ""}</span>}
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
                    onChange={(e) => { const path = e.target.value; const format = exportFormatFromPath(path); setExportConfig(normalizeExportOptions({ ...exportConfig, output_path: path }, format ?? exportFileFormat)); if (format) setExportFileFormat(format); }}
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
                            defaultPath: withExportExtension(exportConfig.output_path || "mixdown", exportFileFormat),
                            filters: [{ name: exportFileFormat.toUpperCase(), extensions: [exportFileFormat] }]
                          }
                        });
                        if (res) {
                          setExportConfig({ ...exportConfig, output_path: withExportExtension(res, exportFileFormat) });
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
                <label htmlFor="export-format">{t("export.format")}</label>
                <select id="export-format" value={exportFileFormat} disabled={isExporting} onChange={event => {
                  const format = EXPORT_FORMATS.find(item => item === event.target.value);
                  if (!format) return;
                  setExportFileFormat(format);
                  setExportConfig(current => normalizeExportOptions({ ...current, output_path: withExportExtension(current.output_path, format) }, format));
                }}>{EXPORT_FORMATS.map(format => <option key={format} value={format}>{format.toUpperCase()}</option>)}</select>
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
                  <option value={88200} disabled={exportFileFormat === "mp3"}>88.2 kHz</option>
                  <option value={96000} disabled={exportFileFormat === "mp3"}>96.0 kHz</option>
                </select>
              </div>

              <div className="export-field">
                <label htmlFor="export-bit-depth">{t("export.bitDepth")}</label>
                <select
                  id="export-bit-depth"
                  value={exportConfig.bits_per_sample}
                  onChange={(e) => setExportConfig({ ...exportConfig, bits_per_sample: parseInt(e.target.value) })}
                  disabled={isExporting || ["mp3", "m4a", "aac"].includes(exportFileFormat)}
                >
                  <option value={16}>{t("export.bit16")}</option>
                  <option value={24}>{t("export.bit24")}</option>
                  <option value={32} disabled={exportFileFormat === "flac"}>{t("export.bit32")}</option>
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
                      <span className="export-error">{describeExportError(exportProgress.error, ui.project?.tracks ?? [], (effect) => getEffectDisplayName(effect, pluginNames, t), t)}</span>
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
          onChangeTheme={(theme) => {
            applyThemePreference(theme);
            if (appSettings) {
              void persistSettings(
                { ...appSettings, general: { ...appSettings.general, theme } },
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
