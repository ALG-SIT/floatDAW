import { editConfirmationRequired, historyConfirmationCopy, type HistoryDirection } from "./editConfirmation";
import { BUILTIN_INSTRUMENT_CATALOG, BUILTIN_INSTRUMENT_TITLES } from "./builtinInstruments";
import { canCreateTrackGroup, visibleGroupTracks } from "./trackGroups";
import { clampAutomationLaneHeight, readAutomationLaneHeights, writeAutomationLaneHeights } from "./automationLaneHeight";
import { useTrackSelection, bulkTrackTargets, makeBulkTrackToggle, makeBulkPluginInsert, isTrackControl, type TrackSelectionModifiers } from "./trackSelection";
import "./track-selection.css";
import "./export-audio.css";
import { TempoLane } from "./components/TempoLane";
import { ChordLane } from "./components/ChordLane";
import { voicingPitchClasses, chordBassPitchClass, emptyHarmony, keyAt } from "./harmony";
import { makeChordsToMidiBatch, makeConformBatch, makeDetectChordsBatch, makeDetectKeyBatch } from "./chordTools";
import { AppIcon } from "./components/AppIcon";
import { TransportDisplay } from "./components/TransportDisplay";
import { DspLoadStatus } from "./components/DspLoadStatus";
import { AudioStatusReadout } from "./components/WorkspaceStatus";
import { TransportTempoInput } from "./components/TransportTempoInput";
import ExternalPartnerPanel from "./components/ExternalPartnerPanel";
import { PartnerComposer } from "./components/PartnerComposer";
import { manageChatgptUsage } from "./components/ChatgptPlanSettings";
import { PartnerMessageFrame } from "./components/PartnerMessageFrame";
import { ACP_AGENTS, acpAgentLabel, type AcpAgent, type PartnerBackend } from "./acp";
import { handleNativeTextEdit } from "./nativeTextEdit";
import { availableBottomTabsFor, resolveBottomTab, type BottomTab } from "./bottomTabs";
import { AddTrackModal } from "./components/AddTrackModal";
import "./workspace-functional.css";
import { PanelTabs } from "./components/PanelTabs";
import { PanelSplitter } from "./components/PanelSplitter";
import { SectionNavigator } from "./components/SongMap";
import { songMap } from "./songMap";
import { SECTION_REPEAT_ACTION } from "./sectionSelection";
import { useSectionNavigation } from "./useSectionNavigation";
import { ProgressIndicator } from "./components/ProgressIndicator";
import { Icon, type IconName } from "./components/Icon";
import { createAnalysisStore } from "./analysisStore";
import { AnalysisPanel } from "./components/AnalysisPanel";
import { PartnerWorkCandidates } from "./components/PartnerWorkCandidates";
import { metadataForEffect } from "./components/GenericEffectParameterGrid";
import { startAsyncPoll } from "./asyncPoll";
import { revealTransientScrollbar } from "./useScrollVisibility";
import { updateMetering } from "./meteringStore";
import { invoke } from "@tauri-apps/api/core";
import { MusicalTypingHost } from "./components/MusicalTypingWindow";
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
import { selectedPianoRegions } from "./pianoRegions";
import { type SnapMode } from "./arrangementEditing";
import Knob from "./components/Knob";
import { TrackChannelControls } from "./components/TrackChannelControls";
import MasterMeter from "./components/MasterMeter";
import SpectrumAnalyzer from "./components/SpectrumAnalyzer";
import TrackHeader from "./components/TrackHeader";
import { resolveTrackColor } from "./components/trackColors";
import { RealtimeParamPreview } from "./realtimeParamPreview";
import { readEditorPreferences, writeSnapMode, subscribeEditorPreferences } from "./editorPreferences";
import { PartnerModelPicker } from "./components/PartnerModelPicker";
import { PartnerServiceChooser } from "./components/PartnerServiceChooser";
import { DEFAULT_AI, aiServices, listModels, providerKey, sameProvider, withAiProvider, type AiService, type PartnerAiSettings, type SetupTarget } from "./partnerProviders";
import SettingsModal, { type SettingsTab } from "./components/SettingsModal";
import { applyThemePreference } from "./theme";
import { SaveTemplateModal } from "./components/SaveTemplateModal";
import { CommandPalette } from "./components/CommandPalette";
import { ShortcutsDialog, chordLabel, shortcutHint } from "./components/ShortcutsDialog";
import { useUndoNotice } from "./useUndoNotice";
import { AuditionScheduler } from "./auditionScheduler";
import { TrackSends, sendRouteKey, sendCreationError } from "./components/TrackSends";
import { StripAudioInput } from "./components/StripAudioInput";
import { ChannelStripInserts } from "./components/ChannelStripInserts";
import { LoopLibrary, type LoopLibraryIndexStatus, type SemanticLoopResult } from "./components/LoopLibrary";
import {
  filterCatalogPlugins,
  PluginCatalogBrowser,
  type BuiltinPluginBrowserEntry,
} from "./components/PluginCatalogBrowser";
import { InstrumentCatalogPicker } from "./components/InstrumentCatalogPicker";
import { SYNTH_PRESETS } from "./components/SynthDevice";
import { isPartnerMagicAudioBusy, usePartnerMagic } from "./partnerMagic";
export { SYNTH_DEFAULTS, SYNTH_PRESETS } from "./components/SynthDevice";
import { formatMessage, resolveLanguage, useI18n } from "./i18n";
import type { MessageKey } from "./locales/en";
import { describeExportError } from "./exportErrors";
import { exportPreflight } from "./exportPreflight";
import { EXPORT_FORMATS, EXPORT_FORMAT_LABELS, exportFormatFromPath, withExportExtension, normalizeExportOptions, supportsFloatBitDepth, type ExportFileFormat } from "./exportFormat";

export interface ChatMessage {
  id: string;
  role: "user" | "model";
  content: string;
  provider?: string;
  draftId?: string;
  route?: AiRouteSummary;
  streaming?: boolean;
  sourcePrompt?: string;
  productionSessionId?: string;
  proposalStatus?: "not_requested" | "ready" | "needs_repair";
  validationErrors?: { code: string; message: string }[];
  planArtifacts?: { stage: string; status: string; content: unknown }[];
  plan?: AiProgressPlanStep[];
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
import { COUNT_IN_OPTIONS, MetronomeControl } from "./components/MetronomeControl";
import { dispatchEditorZoom, editorZoomActionForKey, hasEditorZoom, type EditorZoomAction } from "./editorZoom";
import { TimelineLaneToggles } from "./components/TimelineLaneToggles";
import { ContextInspector } from "./components/ContextInspector";
import type { InspectorSelection } from "./components/ContextInspector";
import { ProjectStart } from "./components/ProjectStart";
import { MidiExportDialog } from "./components/MidiExportDialog";
import { CloseButton } from "./components/CloseButton";
import { formatPluginIdName } from "./components/PluginEditorPage";
import { installTransportSpaceOwner } from "./transportShortcut";
import { TransportToggleCancelled, TransportToggleClient } from "./transportToggleClient";

interface TransportAck { playing: boolean; position_sample: number; loop_enabled: boolean; loop_start: number; loop_end: number; plugin_state_capture_active?: boolean }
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
import { ImportTempoDialog, type ImportTempoDecision } from "./components/ImportTempoDialog";
import { planImport, type ImportFileInfo, type ImportTempoApplied, type TempoChoice } from "./fileImport";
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
  ChordSymbol,
  ClipDetail,
  DesktopEvent,
  DesktopState,
  DiffChange,
  Draft,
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
import { formatMusicalTick, clipStartSample, meterPosition, sampleToBeatTick, barPositionToTick, nearestBarTick, tickToBarPosition, type Viewport } from "./renderer";
import { noteName } from "./components/devices/deviceMath";
import PartnerRunSummary from "./components/PartnerRunSummary";
import { PartnerResponse } from "./components/PartnerResponse";
import { applyPartnerProgress, emptyActivity, finalizeActivity, type PartnerActivity, type PartnerProgressPayload } from "./partnerActivity";
import PreferenceCandidateCard from "./components/PreferenceCandidateCard";
import { partnerRun, preferenceCandidate } from "./partnerArtifacts";
import { HistoryList, historyClock, type HistoryMovePlan } from "./components/HistoryList";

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

/** Elapsed recording time as mm:ss.s. */
function formatRecordingElapsed(frames: number, sampleRate: number): string {
  const seconds = sampleRate > 0 ? Math.max(0, frames) / sampleRate : 0;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds - minutes * 60;
  return `${String(minutes).padStart(2, "0")}:${rest.toFixed(1).padStart(4, "0")}`;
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
  return <div className="partner-live-plan" role="group" aria-label={t("partner.planProgress", { complete, total: plan.length })}>
    <div className="partner-live-plan-heading">{t("partner.planProgress", { complete, total: plan.length })}</div>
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

function compatibleInput(track: TrackDetail, source: string | null | undefined): string | null {
  if (!source) return null;
  const midi = source.startsWith("midir:") || source === "midi-inject";
  return midi === (track.kind === "midi") ? source : null;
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

/**
 * The mixer and the piano roll share one dock height: switching tabs never resizes the dock.
 * Only a drag, a keyboard resize, the splitter double-click or a smaller window changes it.
 */
export const DOCK_MIN_TIMELINE_HEIGHT = 80;
export const DOCK_MIN_HEIGHT = 200;

/** Clamps the shared dock height with the same limits for every bottom tab. */
export function clampDockHeight(value: unknown, editorHeight: number): number {
  return clampBottomHeight(value, editorHeight, DOCK_MIN_TIMELINE_HEIGHT, DOCK_MIN_HEIGHT);
}

/**
 * Vertical chrome inside `.editor-pane` that the dock may never cover (arrangement
 * ruler/header row and scroll gutter). This was 120px while the 53px workspace
 * toolbar lived inside the pane; the toolbar now spans the shell in its own grid
 * row, so counting it here would shrink the dock below its piano-roll minimum.
 */
export const EDITOR_PANE_RESERVED_HEIGHT = 67;

export function clampBottomHeight(
  value: unknown,
  editorHeight: number,
  minTimelineHeight = 180,
  minDockHeight = 200,
): number {
  let num = Number(value);
  if (value === null || value === undefined || isNaN(num)) {
    num = 360;
  }
  const availableHeight = editorHeight - EDITOR_PANE_RESERVED_HEIGHT;
  const maxHeight = Math.max(200, availableHeight - minTimelineHeight);
  const minHeight = Math.min(maxHeight, Math.max(200, minDockHeight));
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
  { id: "float.preamp", key: "preamp" },
] as const;

export { BUILTIN_INSTRUMENT_CATALOG, BUILTIN_INSTRUMENT_TITLES } from "./builtinInstruments";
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

export function builtinInstrumentBrowserEntries(t: TranslateFn): BuiltinPluginBrowserEntry[] {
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

function catalogEntryForEffect(effect: TrackDetail["effects"][number], catalog: PluginCatalogEntry[]): PluginCatalogEntry | undefined {
  const backend = effect.plugin_id.backend === "built_in" ? "builtin" : effect.plugin_id.backend;
  const exact = catalog.find(plugin => plugin.id === `${backend}:${effect.plugin_id.id}`);
  if (exact) {
    // Scan failures synthesize an effect role without inspecting a descriptor.
    if (exact.backend === "vst3" && !exact.available && exact.bundle_path != null && exact.id === `vst3:${exact.bundle_path}`) return undefined;
    return exact;
  }
  if (backend !== "vst3") return undefined;
  const candidates = catalog.filter(plugin => plugin.backend === "vst3" && plugin.bundle_path === effect.plugin_id.id);
  return candidates.length === 1 && candidates[0].available === true ? candidates[0] : undefined;
}

function auComponentRole(effect: TrackDetail["effects"][number]): "instrument" | "effect" | undefined {
  if (effect.plugin_id.backend !== "au") return undefined;
  const parts = effect.plugin_id.id.split(":");
  if (parts.length !== 3 || parts.some(part => part.length !== 4)) return undefined;
  if (parts[0] === "aumu") return "instrument";
  if (parts[0] === "aufx" || parts[0] === "aumf") return "effect";
  return undefined;
}

export function isInstrumentEffect(
  effect: TrackDetail["effects"][number],
  catalog: PluginCatalogEntry[] = [],
): boolean {
  if (effect.plugin_id.id in BUILTIN_INSTRUMENT_TITLES) return true;
  return (catalogEntryForEffect(effect, catalog)?.role ?? auComponentRole(effect)) === "instrument";
}

/** Only classify plug-ins whose role is known; missing catalog entries stay separate. */
export function isEffectRoleKnown(effect: TrackDetail["effects"][number], catalog: PluginCatalogEntry[] = []): boolean {
  if (effect.plugin_id.backend === "built_in" && (
    effect.plugin_id.id in BUILTIN_INSTRUMENT_TITLES || BUILTIN_EFFECT_CATALOG.some(item => item.id === effect.plugin_id.id)
  )) return true;
  const role = catalogEntryForEffect(effect, catalog)?.role ?? auComponentRole(effect);
  return role === "instrument" || role === "effect" || role === "midi_effect";
}

/** Get localized or clean display name for any effect (built-in instrument, built-in effect, catalog plugin, or AU/VST3) */
export function getEffectDisplayName(
  effect: Pick<TrackDetail["effects"][number], "plugin_id">,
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

/** Bind approval to an explicit target, or the project revision currently displayed. */
export function destructiveBatchRevision(baseRevision: number | undefined, displayedRevision: number | undefined): number {
  const revision = baseRevision ?? displayedRevision;
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 0) {
    throw new Error("Destructive approval requires a valid target revision");
  }
  return revision;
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

/** Inserts the first instrument at slot 0, or replaces the existing instrument slot. */
export function makeInsertOrReplaceInstrumentCommand(
  track: TrackDetail,
  pluginId: string,
  instanceId: string,
  pluginName: string,
  catalog: PluginCatalogEntry[],
  t: TranslateFn = defaultT,
): Batch {
  if (track.effects.some(effect => !isEffectRoleKnown(effect, catalog))) {
    throw new Error("Cannot replace an instrument while a plug-in role is unconfirmed");
  }
  const instrumentIndexes = track.effects.flatMap((effect, index) =>
    isInstrumentEffect(effect, catalog) ? [index] : [],
  );
  if (instrumentIndexes.length === 0) {
    return makeInsertPluginCommand(track.track_id, pluginId, instanceId, 0, pluginName, t);
  }

  // Remove the old instrument before inserting a fresh UUID. A slot replacement
  // must never re-use another instrument's parameters or captured state.
  return {
    label: t("cmd.addPlugin", { name: pluginName || pluginId }),
    commands: [
      ...makeRemoveEffectsCommand(track.track_id, instrumentIndexes.map(index => track.effects[index].id), "").commands,
      ...makeInsertPluginCommand(track.track_id, pluginId, instanceId, instrumentIndexes[0], pluginName, t).commands,
    ],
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

/** Removes only the explicitly selected instances; surviving state stays in core. */
export function makeRemoveEffectsCommand(
  trackId: string,
  instances: string[],
  label: string,
): Batch {
  return {
    label,
    commands: instances.map(instance => ({ kind: "remove_effect", payload: { track: trackId, instance } })),
  };
}

/** Reorders existing instances without replacing their state or references. */
export function makeReorderEffectChainCommand(
  track: TrackDetail,
  effects: TrackDetail["effects"],
  label: string,
): Batch {
  return {
    label,
    commands: [{ kind: "reorder_plugin_chain", payload: { track: track.track_id, instances: effects.map(effect => effect.id) } }],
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
  const [musicalTypingOpen, setMusicalTypingOpen] = useState(() => {
    try { return localStorage.getItem("float.musicalTyping.open") === "true"; } catch { return false; }
  });
  useEffect(() => { try { localStorage.setItem("float.musicalTyping.open", String(musicalTypingOpen)); } catch { /* storage unavailable */ } }, [musicalTypingOpen]);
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
  const paletteZoomFocus = useRef<Element | null>(null);
  const zoomEditor = useCallback((action: EditorZoomAction, focus = document.activeElement) => {
    dispatchEditorZoom(action, focus, fallback => {
      // The arrangement has fixed lane heights; vertical zoom belongs to the piano roll.
      if (fallback === "inY" || fallback === "outY") return;
      if (fallback === "fit") timelineRef.current?.fit();
      else timelineRef.current?.zoom(fallback === "in" ? 1 / 1.2 : 1.2);
    });
  }, []);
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
  const reanalyzeLoops = useCallback(async () => {
    await invoke("reanalyze_loop_library");
    await pollLoopIndexStatus();
  }, [pollLoopIndexStatus]);
  const rescanLoops = useCallback(async () => {
    await invoke("refresh_loop_library_index");
    await pollLoopIndexStatus();
  }, [pollLoopIndexStatus]);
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
  const [playingPreview, setPlayingPreview] = useState<string | null>(null);
  const [aiAnnouncement, setAiAnnouncement] = useState("");
  const [partnerBackend, setPartnerBackend] = useState<PartnerBackend>("builtin");
  const [choosingPartner, setChoosingPartner] = useState(false);
  const [connectedAgents, setConnectedAgents] = useState<Partial<Record<AcpAgent, boolean>>>({});
  const [newAgentSession, setNewAgentSession] = useState<Partial<Record<AcpAgent, number>>>({});
  const reportAgentConnection = useCallback((agent: AcpAgent, ready: boolean) => {
    setConnectedAgents(previous => previous[agent] === ready ? previous : { ...previous, [agent]: ready });
  }, []);
  const [externalBusy, setExternalBusy] = useState(false);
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
        if (plan) {
          setAiProgressPlan(plan);
          setChatMessages(messages => messages.map(message => message.id === `assistant-${requestId}` ? { ...message, plan } : message));
        }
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
  const [providerConnectionRevision, setProviderConnectionRevision] = useState(0);
  const refreshProviderConnections = () => setProviderConnectionRevision(revision => revision + 1);
  const [settingsInitialTab, setSettingsInitialTab] = useState<SettingsTab>("general");
  const [settingsAiProvider, setSettingsAiProvider] = useState<SetupTarget>();
  const savingPartnerModel = useRef(false);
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
  const [automationLaneHeights, setAutomationLaneHeights] = useState(readAutomationLaneHeights);
  const resizeAutomationLane = (id: string, height: number) => {
    setAutomationLaneHeights(previous => {
      const next = { ...previous, [id]: clampAutomationLaneHeight(height) };
      writeAutomationLaneHeights(next);
      return next;
    });
  };
  const [expandedTrackIds, setExpandedTrackIds] = useState<Set<string>>(() => new Set());
  const [refineFeedback, setRefineFeedback] = useState<Record<string, string>>({});
  const [refineRouting, setRefineRouting] = useState<Record<string, "replace" | "extend" | "adjust">>({});
  const [browserTab, setBrowserTab] = useState<"inspector" | "loops" | "sections">("inspector");
  const [showAddTrack, setShowAddTrack] = useState(false);
  const [contextTab, setContextTab] = useState<"partner" | "history" | "analysis">("partner");
  const [layoutProfile, setLayoutProfile] = useState<"compose" | "mix" | "partner">("compose");
  const [tempoMapOpen, setTempoMapOpen] = useState(false);
  // The chord lane opens by itself the first time a project with harmony is shown.
  const [chordLaneOpen, setChordLaneOpen] = useState(false);
  const chordLaneAutoOpenedRef = useRef(false);
  const chordAuditionRef = useRef<AuditionScheduler | null>(null);
  if (!chordAuditionRef.current) {
    chordAuditionRef.current = new AuditionScheduler((instanceId, note, velocity) => {
      void invoke("trigger_instrument_note", { instanceId, note, velocity }).catch(() => undefined);
    }, 700);
  }
  useEffect(() => () => chordAuditionRef.current?.dispose(), []);
  const [browserOpen, setBrowserOpen] = useState(true);
  const [contextOpen, setContextOpen] = useState(false);
  const [selectedSectionId, setSelectedSectionId] = useState<string | null>(null);
  const panelOpener = useRef<HTMLElement | null>(null);
  const closeContext = useCallback(() => {
    setContextOpen(false);
    requestAnimationFrame(() => {
      const opener = panelOpener.current;
      if (opener?.isConnected && opener !== document.body && opener.getClientRects().length > 0) opener.focus();
      else document.querySelector<HTMLButtonElement>(".context-toggle")?.focus();
    });
  }, []);
  useEffect(() => {
    if (!contextOpen) return;
    document.querySelector<HTMLButtonElement>('.ai-pane [role="tab"][aria-selected="true"]')?.focus();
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
    return 300;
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
    (tab: "partner" | "inspector" | "history" | "analysis", opener?: HTMLElement) => {
      panelOpener.current = opener ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
      if (tab === "inspector") {
        setBrowserTab("inspector");
        setBrowserOpen(true);
        if (windowWidth <= 1366) setContextOpen(false);
        return;
      }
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

  const [bottomTab, setBottomTab] = useState<BottomTab>("mixer");
  const [bottomHeight, setBottomHeight] = useState(() => {
    let saved: string | null = null;
    if (typeof window !== "undefined") {
      saved = localStorage.getItem("float-bottom-height");
    }
    const initialEditorHeight = typeof window !== "undefined" ? window.innerHeight : 800;
    // Give the vertical channel layout room while retaining a usable timeline on short windows.
    const defaultHeight = Math.max(PIANO_ROLL_MIN_DOCK_HEIGHT, Math.min(400, Math.round(initialEditorHeight * 0.4)));
    return clampDockHeight(saved ?? defaultHeight, initialEditorHeight);
  });

  useEffect(() => {
    const editorPane = document.querySelector(".editor-pane");
    const editorHeight = editorPane ? editorPane.getBoundingClientRect().height : windowHeight;
    const clamped = clampDockHeight(bottomHeight, editorHeight);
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
      nextHeight = clampDockHeight(bottomHeight + 10, editorHeight);
    } else if (e.key === "ArrowDown") {
      nextHeight = clampDockHeight(bottomHeight - 10, editorHeight);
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
  const [tempoPrompt, setTempoPrompt] = useState<null | {
    choices: TempoChoice[];
    resolve: (decision: ImportTempoDecision) => void;
  }>(null);
  const trackSelection = useTrackSelection(tracks, ui.project?.project_path, lastSelectedClipId);
  const selectedTrackId = trackSelection.active;
  const selectedTrackIds = trackSelection.ids;
  const trackGroups = ui.project?.track_groups ?? [];
  const arrangementTracks = visibleGroupTracks(tracks, trackGroups);
  const outputLabel = (track: TrackDetail) => track.kind === "master" ? t("send.stereo") : tracks.find(item => item.track_id === trackGroups.find(group => group.members.includes(track.track_id))?.bus)?.name ?? t("track.kindMaster");
  const setSelectedTrackId = trackSelection.focus;
  const mixerTracks = [...tracks].sort((a, b) => Number(a.kind === "master" || a.kind === "bus") - Number(b.kind === "master" || b.kind === "bus"));
  const selectTrackOnSurface = (id: string, event: TrackSelectionModifiers, order: TrackDetail[]) => {
    trackSelection.select(id, event, order.map(track => track.track_id));
    setSelectedClipIds(new Set());
    setLastSelectedClipId(null);
  };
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

  const [effectBrowser, setEffectBrowser] = useState<{ surface: "mixer" | "inspector"; trackId: string } | null>(null);
  useEffect(() => {
    if (bottomOpen) return;
    if (document.activeElement?.closest(".dock-content, .plugin-ux-picker")) bottomToggleRef.current?.focus();
    setEffectBrowser(previous => previous?.surface === "mixer" ? null : previous);
  }, [bottomOpen]);
  useEffect(() => { setEffectBrowser(previous => previous && previous.trackId !== selectedTrackId ? null : previous); }, [selectedTrackId]);
  const [showExportDialog, setShowExportDialog] = useState(false);
  const [showMidiExportDialog, setShowMidiExportDialog] = useState(false);
  const canOpenMidiExport = ui.project !== null && !ui.busy;
  const openMidiExport = () => { if (canOpenMidiExport) setShowMidiExportDialog(true); };
  useEffect(() => { if (!ui.project) setShowMidiExportDialog(false); }, [ui.project]);
  const [exportConfig, setExportConfig] = useState<ExportConfig>({
    output_path: "",
    target_hz: 48000,
    bits_per_sample: 24,
    range_kind: "all",
    is_stem: false,
    tail_seconds: 2,
  });
  const exportPreflightIssues = exportPreflight(exportConfig, transport);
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
    let revision: number | undefined;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const poll = async () => {
      const status = await invoke<PluginScanStatus>("get_plugin_scan_status").catch(() => null);
      if (cancelled) return;
      if (status && status.catalog_revision !== revision) {
        revision = status.catalog_revision;
        await refreshExpensiveMetadata();
        if (cancelled) return;
      }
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
    async (operation: () => Promise<unknown>, shouldRefresh = true, isCancelled?: (result: unknown) => boolean): Promise<boolean> => {
      dispatch({ type: "busy", busy: true });
      dispatch({ type: "error", error: null });
      markCommandIssued();
      try {
        const result = await operation();
        if (isCancelled?.(result)) return false;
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

  const historyMoveActive = useRef(false);
  const invokeHistoryMove = useCallback((direction: HistoryDirection, baseRevision?: number) =>
    invoke<{ revision: number } | null>(direction, { baseRevision, confirmationCopy: historyConfirmationCopy(direction, t) }), [t]);
  const moveHistory = (direction: HistoryDirection, plan: HistoryMovePlan) => {
    const project = ui.project;
    const canMove = direction === "redo" ? "can_redo" : "can_undo";
    if (ui.busy || historyMoveActive.current || !project?.[canMove] || plan.length === 0) return;
    historyMoveActive.current = true;
    void run(async () => {
      let revision = project.revision;
      for (const step of plan) {
        const state = await invoke<DesktopState>("query_state");
        const history = direction === "redo" ? state.redo_history : state.history;
        if (state.project_path !== project.project_path || state.revision !== revision || !state[canMove]
          || !step.every((entry, index) => history?.[index]?.history_entry_id === entry.history_entry_id
            && history[index]?.resulting_snapshot_id === entry.resulting_snapshot_id)) {
          throw new Error(t("inspC.historyChanged"));
        }
        // The existing history command remains responsible for permission and confirmation.
        // A rejected confirmation returns null; never proceed to the next step.
        const result = await invokeHistoryMove(direction, revision);
        if (result === null) break;
        if (result.revision !== revision + 1) throw new Error(t("inspC.historyChanged"));
        revision = result.revision;
      }
    }, false).finally(async () => {
      try { await refresh(); } finally { historyMoveActive.current = false; }
    });
  };

  const askImportTempo = useCallback((choices: TempoChoice[]) =>
    new Promise<ImportTempoDecision>((resolve) => setTempoPrompt({ choices, resolve })), []);

  /**
   * Imports dropped or picked files: audio through the background import worker, MIDI as
   * one batch per file. When a file declares a tempo the project does not have, the user
   * decides first whether the project adopts it.
   */
  const importFiles = useCallback(async (paths: string[], dropTrackId: string | null, sample: number, loop?: { stretchFactor?: number; baseRevision?: number }) => {
    if (paths.length === 0 || importActivity) return;
    // Import deliberately does NOT go through `run()`: that sets the global busy flag, which
    // disables the whole UI. An import can take tens of seconds, and the task requires the app
    // to stay operable while it runs. Errors and refreshes are handled per file instead.
    dispatch({ type: "error", error: null });
    const failures: string[] = [];
    try {
      const files = await invoke<ImportFileInfo[]>("inspect_import_files", { paths, anchorSample: sample });
      const dropTrack = dropTrackId ? tracks.find((track) => track.track_id === dropTrackId) : undefined;
      const plan = planImport(files, dropTrack ? { trackId: dropTrack.track_id, kind: dropTrack.kind } : null);
      for (const skipped of plan.skipped) {
        failures.push(`${skipped.fileName}: ${skipped.reason ?? t("import.unsupportedFile")}`);
      }

      let startSample = sample;
      if (!loop && plan.steps.length > 0 && plan.tempoChoices.length > 0) {
        const decision = await askImportTempo(plan.tempoChoices);
        if (decision.kind === "cancel") return;
        if (decision.kind === "adopt") {
          const applied = await invoke<ImportTempoApplied>("apply_import_tempo", {
            path: decision.choice.path,
            anchorSample: sample,
          });
          // The tempo change moves bar lines; keep the files on the bar they were dropped on.
          startSample = applied.anchor_sample;
          if (!frontendDeliveryFrozen()) await refresh();
        }
      }

      for (const [index, step] of plan.steps.entries()) {
        const { fileName } = step;
        try {
          if (step.kind === "midi") {
            setImportActivity({ fileName, current: index + 1, total: plan.steps.length });
            await invoke("import_midi_file", { path: step.path, trackId: step.trackId, startSample });
          } else {
            // The client owns the job id so the listener can be installed before the backend has
            // any chance to emit. Minting it backend-side and returning it from `invoke` lost the
            // terminal event for fast (cache-hit) imports, hanging this promise forever.
            const jobId = newJobId();
            setImportActivity({ fileName, current: index + 1, total: plan.steps.length, jobId, stage: "validate" });
            await runImportJob(
              {
                invoke: (command, args) => invoke(command, args),
                listen: (event, handler) => listen<ImportProgressPayload>(event, handler),
                onProgress: (payload) =>
                  setImportActivity({
                    fileName,
                    current: index + 1,
                    total: plan.steps.length,
                    jobId,
                    progress: payload.progress,
                    stage: payload.stage,
                  }),
              },
              { path: step.path, trackId: step.trackId, startSample, jobId, stretchFactor: loop?.stretchFactor, baseRevision: loop?.baseRevision },
            );
          }
          // Publish each file as it lands rather than after the whole batch, so a long
          // multi-file import shows finished clips as they arrive.
          if (!frontendDeliveryFrozen()) await refresh();
        } catch (error) {
          if (error instanceof Error && error.message === IMPORT_CANCELLED_MARKER) {
            // Cancelling one file cancels the rest of the batch too.
            failures.push(`${fileName}: ${t("importJob.cancelled")}`);
            break;
          }
          const message =
            error instanceof Error && error.message === IMPORT_FAILED_MARKER ? t("importJob.failed") : errorMessage(error);
          // One broken file must not stop the others.
          failures.push(`${fileName}: ${message}`);
        }
      }
    } catch (error) {
      failures.push(errorMessage(error));
    } finally {
      setImportActivity(null);
      setTempoPrompt(null);
      if (failures.length > 0) dispatch({ type: "error", error: failures.join("\n") });
    }
  }, [refresh, importActivity, tracks, t, askImportTempo]);

  const chooseAndImportFiles = useCallback(async (trackId: string | null = null) => {
    try {
      const paths = await invoke<string[]>("pick_import_files");
      if (paths.length > 0) await importFiles(paths, trackId, transport?.position_sample ?? 0);
    } catch (error) {
      dispatch({ type: "error", error: errorMessage(error) });
    }
  }, [importFiles, transport?.position_sample]);

  const handleDroppedFiles = useCallback(async (paths: string[], trackId: string | null, sample: number) => {
    await importFiles(paths, trackId, sample);
  }, [importFiles]);

  const applyBatch = useCallback(
    (batch: Batch, source: "ui" | "keyboard" | "midi" | "ai" | "mcp" | "macro" = "ui", actionId?: string, baseRevision?: number) => {
      return run(async () => {
        // A safe batch can complete with a void IPC result. Only the approval
        // endpoint uses null to mean that the user cancelled the edit.
        const payload = { batch: structuredClone(batch), source, actionId, baseRevision };
        try {
          await invoke("apply_batch", payload);
          return true;
        } catch (error) {
          const confirmation = editConfirmationRequired(error);
          if (!confirmation) throw error;
          const plugins = confirmation.unavailable_plugins;
          const confirmationReason = plugins.length > 0
            ? t("history.pluginStateUnavailable", { plugins: plugins.join(", ") })
            : t("history.confirmationRequired");
          const revision = destructiveBatchRevision(baseRevision, ui.project?.revision);
          return invoke("confirm_destructive", { ...payload, baseRevision: revision, confirmationReason });
        }
      }, true, result => result === null);
    },
    [run, t, ui.project?.revision],
  );

  const [isSaving, setIsSaving] = useState(false);
  const [lastSave, setLastSave] = useState<{ path: string; time: number } | null>(null);
  const [showSaveTemplate, setShowSaveTemplate] = useState(false);
  const [templateNotice, setTemplateNotice] = useState<string | null>(null);
  /** The project load notice the user dismissed; a different notice text shows again. */
  const [dismissedLoadNotice, setDismissedLoadNotice] = useState<string | null>(null);
  // Offer Undo only after the deletion has committed.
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
        setLastSave({ path: project.project_path, time: Date.now() });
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
      return true;
    }
    return false;
  }, [applyBatch, tracks.length]);

  // The project keeps exactly one master. Choosing Master selects the existing one; only a project
  // without a master gets the ordinary add_track command (the backend enforces the invariant).
  const existingMasterId = useMemo(() => tracks.find(track => track.kind === "master")?.track_id ?? null, [tracks]);
  const addOrSelectMasterTrack = useCallback(async () => {
    if (existingMasterId) {
      setSelectedTrackId(existingMasterId);
      return true;
    }
    const id = crypto.randomUUID();
    if (await applyBatch({ label: t("cmd.addMasterTrack"), commands: [{ kind: "add_track", payload: { id, kind: "master", name: "Master" } }] })) {
      setSelectedTrackId(id);
      return true;
    }
    return false;
  }, [applyBatch, existingMasterId, t]);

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
      return true;
    }
    return false;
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

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<string>("float://focus-drum-midi-clip", ({ payload: clipId }) => {
      if (disposed) return;
      const owner = tracks.find(track => track.clips.some(clip => clip.clip_id === clipId && clip.content.type === "midi"));
      if (!owner) return;
      setSelectedTrackId(owner.track_id);
      setSelectedClipIds(new Set([clipId]));
      setLastSelectedClipId(clipId);
      openBottomTab("piano");
    }).then(stop => { if (disposed) stop(); else unlisten = stop; }).catch(() => {});
    return () => { disposed = true; unlisten?.(); };
  }, [tracks, openBottomTab, setSelectedTrackId]);

  const harmony = ui.project?.harmony ?? emptyHarmony();
  useEffect(() => {
    if (chordLaneAutoOpenedRef.current || !ui.project) return;
    chordLaneAutoOpenedRef.current = true;
    if ((ui.project.harmony?.chords.length ?? 0) > 0 || (ui.project.harmony?.key_signatures.length ?? 0) > 0) setChordLaneOpen(true);
  }, [ui.project]);
  const selectedMidiClips = useMemo(
    () => tracks.flatMap(track => track.clips).filter(clip => selectedClipIds.has(clip.clip_id) && clip.content.type === "midi"),
    [tracks, selectedClipIds],
  );
  const auditionChord = useCallback((symbol: ChordSymbol) => {
    const withInstrument = (track: TrackDetail | undefined) => track?.effects.find(effect => effect.enabled && isInstrumentEffect(effect, pluginNames))?.id;
    const instanceId = withInstrument(tracks.find(track => track.track_id === selectedTrackId)) ?? tracks.map(withInstrument).find(Boolean);
    if (!instanceId) return;
    const bass = 36 + chordBassPitchClass(symbol);
    const voices = voicingPitchClasses(symbol, 4).map(pitchClass => 60 + pitchClass);
    for (const note of [bass, ...voices]) chordAuditionRef.current?.audition(instanceId, note, 84);
  }, [tracks, selectedTrackId, pluginNames]);
  const applyChordToolBatch = useCallback(async (batch: Batch | null, emptyMessage: MessageKey) => {
    if (!batch) {
      dispatch({ type: "error", error: t(emptyMessage) });
      return;
    }
    await applyBatch(batch, "ui", undefined, ui.project?.revision);
  }, [applyBatch, t, ui.project?.revision]);
  const renderChordLane = (viewport: { width: number; startTick: number; endTick: number; tickToX: (tick: number) => number; xToTick: (x: number) => number }) => {
    const meter = ui.project?.meter_segments ?? [];
    const barStartAt = (tick: number) => barPositionToTick(Math.floor(tickToBarPosition(tick, meter)), meter);
    const barLengthAt = (tick: number) => {
      const start = barStartAt(tick);
      return Math.max(1, barPositionToTick(Math.floor(tickToBarPosition(tick, meter)) + 1, meter) - start);
    };
    const snapTick = (tick: number) => {
      const quarter = 960_000;
      const grid: Partial<Record<SnapMode, number>> = { beat: quarter, "1/4": quarter, "1/2": 2 * quarter, "1/8": quarter / 2, "1/16": quarter / 4, "1/32": quarter / 8, "1/2t": (8 * quarter) / 6, "1/4t": (2 * quarter) / 3, "1/8t": quarter / 3, "1/16t": quarter / 6, auto: quarter };
      if (snapMode === "bar") return nearestBarTick(tick, meter);
      if (snapMode === "off") return Math.max(0, Math.round(tick));
      const step = grid[snapMode] ?? quarter;
      return Math.max(0, Math.round(tick / step) * step);
    };
    const selectedMidiTrack = tracks.find(track => track.track_id === selectedTrackId && track.kind === "midi") ?? null;
    return <ChordLane {...viewport} harmony={harmony} busy={ui.busy} t={t}
      snapTick={snapTick} barStartAt={barStartAt} barLengthAt={barLengthAt}
      onAudition={auditionChord}
      onUpsertChord={(chord, label) => applyBatch({ label, commands: [{ kind: "upsert_chord", payload: { chord } }] }, "ui", undefined, ui.project?.revision)}
      onDeleteChord={id => applyBatch({ label: t("chords.cmdDelete"), commands: [{ kind: "delete_chord", payload: { chord_id: id } }] }, "ui", undefined, ui.project?.revision)}
      onUpsertKey={(key, label) => applyBatch({ label, commands: [{ kind: "upsert_key_signature", payload: { key } }] }, "ui", undefined, ui.project?.revision)}
      onDeleteKey={id => applyBatch({ label: t("chords.cmdDeleteKey"), commands: [{ kind: "delete_key_signature", payload: { key_id: id } }] }, "ui", undefined, ui.project?.revision)}
      tools={[
        { id: "detect", label: t("chords.detect"), disabled: selectedMidiClips.length === 0, run: () => void applyChordToolBatch(makeDetectChordsBatch(selectedMidiClips, harmony, t), selectedMidiClips.length ? "chords.detectNone" : "chords.noSelection") },
        { id: "detect-key", label: t("chords.detectKey"), disabled: selectedMidiClips.length === 0, run: () => void applyChordToolBatch(makeDetectKeyBatch(selectedMidiClips, harmony, t), "chords.noSelection") },
        { id: "to-midi", label: t("chords.toMidi"), disabled: harmony.chords.length === 0, run: () => void applyChordToolBatch(makeChordsToMidiBatch(harmony, selectedMidiTrack, t("chords.trackName"), t), "chords.noChords") },
        ...(["scale", "chord", "bass", "parallel"] as const).map(mode => ({
          id: `conform-${mode}`,
          label: `${t("chords.conform")}: ${t(({ scale: "chords.conformScale", chord: "chords.conformChord", bass: "chords.conformBass", parallel: "chords.conformParallel" } as const)[mode])}`,
          disabled: selectedMidiClips.length === 0 || (mode === "scale" ? harmony.key_signatures.length === 0 : harmony.chords.length === 0),
          run: () => void applyChordToolBatch(makeConformBatch(selectedMidiClips, mode, t), "chords.noSelection"),
        })),
      ]}
    />;
  };

  const audioRecording = ui.project?.recording.recording && tracks.some(track =>
    track.track_id === ui.project?.recording.armed_track && track.kind === "audio");
  const stopInFlight = useRef(false);
  const finalizeAudio = useCallback(async () => {
    if (stopInFlight.current) return;
    stopInFlight.current = true;
    try {
      // A commit conflict can leave a stopped, retryable take. Reconcile even on failure.
      if (!await run(() => invoke("stop_recording"))) await refresh();
    } finally {
      stopInFlight.current = false;
    }
  }, [run, refresh]);
  const controlTransport = useCallback(async (action: "play" | "stop" | "seek") => {
    if (action === "stop" && audioRecording) return finalizeAudio();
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
  }, [audioRecording, finalizeAudio, isCaptureActive, ui.project?.recording.recording]);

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

  // The metronome volume lives in the metronome popover; let the running click follow the slider at once.
  const previewMetronomeVolume = useCallback((volume: number) => {
    void invoke("set_metronome", { enabled: transport?.metronome_enabled ?? false, volume })
      .catch(error => dispatch({ type: "error", error: errorMessage(error) }));
  }, [transport?.metronome_enabled]);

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

  const startExport = useCallback(async () => {
    if (isExporting || exportPreflight(exportConfig, transport).length > 0) return;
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
        readiness_notes: [],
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
        readiness_notes: [],
        degraded: false,
      });
    }
  }, [exportConfig, exportFileFormat, transport, isExporting]);

  const armTrack = useCallback(async (track: TrackDetail, source?: string | null, channels?: 1 | 2) => {
    const current = ui.project?.recording;
    await invoke<RecordingStatus>("arm_recording", {
      track: current?.armed_track === track.track_id && source === undefined ? null : track.track_id,
      inputSource: compatibleInput(track, source === undefined ? current?.input_source : source),
      countInBars: current?.count_in_bars ?? 0,
      ...(track.kind === "audio" && (channels || current?.capture_channels === 2) ? { captureChannels: channels ?? 2 } : {}),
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
    if (audioRecording) return finalizeAudio();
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
          ...(recordTargetTrack.kind === "audio" && ui.project?.recording.capture_channels === 2 ? { captureChannels: 2 } : {}),
          inputSource: compatibleInput(recordTargetTrack, ui.project?.recording.input_source),
          countInBars: ui.project?.recording.count_in_bars ?? 0,
        });
        await invoke("start_recording");
      });
      return;
    }
    await run(() => invoke(ui.project?.recording.recording ? "stop_recording" : "start_recording"));
  }, [audioRecording, finalizeAudio, run, recordingTakePending, ui.project?.recording.recording, ui.project?.recording.armed_track, ui.project?.recording.capture_channels, ui.project?.recording.input_source, ui.project?.recording.count_in_bars, isCaptureActive, recordTargetTrack, t]);


  const openSettings = useCallback(async (tab: SettingsTab = "general", provider?: SetupTarget) => {
    setSettingsInitialTab(tab);
    setSettingsAiProvider(provider);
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
    async (next: AppSettings, applyAudio: boolean, waitForSave = false) => {
      if (!waitForSave) {
        appSettingsRef.current = next;
        setAppSettings(next);
      }
      setSettingsBusy(true);
      setSettingsError(null);
      setSettingsNotice(null);
      try {
        await invoke("set_app_settings", { settings: next, applyAudio });
        if (waitForSave) {
          appSettingsRef.current = next;
          setAppSettings(next);
        }
        if (applyAudio) {
          setSettingsNotice(t("settings.applied"));
          await refresh();
        }
        return true;
      } catch (error) {
        setSettingsError(t("settings.applyFailed", { message: String(error) }));
        return false;
      } finally {
        setSettingsBusy(false);
      }
    },
    [refresh, t],
  );

  // ポップオーバーの音量: ドラッグ中は表示と鳴っているクリックへ即時反映し、確定時に設定へ保存する（適用ボタンは不要）。
  const changeMetronomeVolume = useCallback((volume: number) => {
    const latest = appSettingsRef.current;
    if (latest) {
      const next = { ...latest, audio: { ...latest.audio, metronome_volume: volume } };
      appSettingsRef.current = next;
      setAppSettings(next);
    }
    previewMetronomeVolume(volume);
  }, [previewMetronomeVolume]);

  const commitMetronomeVolume = useCallback((volume: number) => {
    const latest = appSettingsRef.current;
    if (!latest) return;
    void persistSettings({ ...latest, audio: { ...latest.audio, metronome_volume: volume } }, false);
  }, [persistSettings]);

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

  const toggleTracks = useCallback((track: TrackDetail, type: "mute" | "solo", source: "ui" | "keyboard" = "ui") => {
    if (ui.busy || !ui.project) return;
    const batch = makeBulkTrackToggle(tracks, selectedTrackIds, track, type, makeSetTrackCommand(track.track_id, { type, value: !track[type] }, track.name, t).label);
    if (batch.commands.length) void applyBatch(batch, source, "command.set_track_param", ui.project.revision);
  }, [ui.busy, ui.project, tracks, selectedTrackIds, applyBatch, t]);
  const duplicatePending = useRef(false);
  const duplicateTracks = useCallback(async (clickedId?: string, includeClips = false) => {
    if (!ui.project || ui.busy || duplicatePending.current) return;
    const targets = clickedId ? bulkTrackTargets(tracks, selectedTrackIds, clickedId) : tracks.filter(track => selectedTrackIds.has(track.track_id));
    const trackIds = targets.filter(track => track.kind !== "master").map(track => track.track_id);
    if (!trackIds.length) return;
    const baseRevision = ui.project.revision;
    duplicatePending.current = true;
    try {
      // Like other edit IPCs, run() accepts an opaque response and refreshes the
      // authoritative snapshot. Keep source selection/focus; do not infer new IDs.
      await run(() => invoke("duplicate_tracks", { trackIds, baseRevision, ...(includeClips && { includeClips }) }));
    } finally { duplicatePending.current = false; }
  }, [ui.project, ui.busy, tracks, selectedTrackIds, run]);

  const handleInsertPluginFromCatalog = useCallback(
    (plugin: PluginCatalogEntry, forceNewTrack = false, targetTrackId?: string) => {
      const currentSelectedTrack = tracks.find((track) => track.track_id === (targetTrackId ?? selectedTrackId)) ?? null;
      if (ui.busy || !ui.project || (targetTrackId && !currentSelectedTrack)) return;
      if (!plugin.available || !plugin.enabled) return;
      if (plugin.role === "instrument") {
        const instanceId = crypto.randomUUID();
        if (!forceNewTrack && currentSelectedTrack && currentSelectedTrack.kind === "midi" && currentSelectedTrack.effects.every(effect => isEffectRoleKnown(effect, pluginNames))) {
          void applyBatch(
            makeInsertOrReplaceInstrumentCommand(
              currentSelectedTrack,
              plugin.id,
              instanceId,
              plugin.name,
              pluginNames,
              t,
            ), "ui", undefined, ui.project.revision,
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
            ), "ui", undefined, ui.project.revision,
          );
        }
      } else {
        const targetTrack = currentSelectedTrack ?? tracks[0];
        if (targetTrack) {
          const batch = makeBulkPluginInsert(tracks, selectedTrackIds, targetTrack.track_id, plugin, t("cmd.addPlugin", { name: plugin.name }));
          if (batch.commands.length) void applyBatch(batch, "ui", undefined, ui.project.revision);
        }
      }
    },
    [selectedTrackId, selectedTrackIds, tracks, applyBatch, pluginNames, t, ui.busy, ui.project],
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

  // Single owned play/stop toggle: the BACKEND decides play vs stop atomically and de-duplicates by request id,
  // so overlapping presses alternate regardless of when any acknowledgement arrives, and a retry after a lost
  // acknowledgement cannot toggle twice. The window capture owner and the detached editor/native paths share it.
  // One client per project session: a project switch or unmount cancels unsent presses (they never reach the
  // new project and never touch state) and retires the ticket; the next project registers its own.
  const projectSessionKey = ui.project?.project_path ?? "";
  const analysisStore = useMemo(createAnalysisStore, [projectSessionKey]);
  const playbackLoop = transport ? { enabled: transport.loop_enabled, start: transport.loop_start, end: transport.loop_end } : null;
  const canMoveSection = !isCaptureActive && !ui.project?.recording.recording;
  const sectionNavigation = useSectionNavigation({
    loop: playbackLoop, history: ui.project?.history ?? [], onSelect: setSelectedSectionId,
    applyBatch: batch => applyBatch(batch, "ui", SECTION_REPEAT_ACTION, ui.project?.revision),
    seek: sample => invoke("transport_control", { action: { action: "seek", sample } }),
    play: () => invoke("transport_control", { action: { action: "play" } }),
    focusRange: (start, end) => timelineRef.current?.focusRange(start, end),
    fit: () => timelineRef.current?.fit(),
    loopLabel: target => t("cmd.loopSection", { name: target.name }),
    disableLabel: t("cmd.disableLoop"), canMove: canMoveSection,
    onError: error => dispatch({ type: "error", error: errorMessage(error) }),
  });
  const transportClient = useRef<TransportToggleClient<TransportAck> | null>(null);
  useEffect(() => {
    const client = new TransportToggleClient<TransportAck>({
      register: () => invoke<string>("transport_register"),
      release: ticket => invoke("transport_release", { ticket }),
      toggle: requestId => invoke("transport_toggle", { requestId }),
    });
    transportClient.current = client;
    return () => {
      if (transportClient.current === client) transportClient.current = null;
      void client.close();
    };
  }, [projectSessionKey]);
  // Read through a ref so the callback (and the keydown/keyup owner built on it) stays stable across renders.
  const toggleBlockedRef = useRef(false);
  toggleBlockedRef.current = isCaptureActive && !(ui.transport ?? ui.project?.transport)?.playing;
  const audioStopRef = useRef<typeof finalizeAudio | null>(null);
  audioStopRef.current = audioRecording ? finalizeAudio : null;
  const toggleTransportOnce = useCallback(() => {
    if (audioStopRef.current) {
      void audioStopRef.current();
      return;
    }
    if (toggleBlockedRef.current) return;
    const client = transportClient.current;
    if (!client) return;
    client.toggle().then(result => {
      if (transportClient.current !== client || !result) return; // cancelled or superseded: never apply
      dispatch({
        type: "transport_ack",
        playing: result.playing,
        positionSample: result.position_sample,
        loopEnabled: result.loop_enabled,
        loopStart: result.loop_start,
        loopEnd: result.loop_end,
        pluginStateCaptureActive: result.plugin_state_capture_active,
      });
    }, error => {
      if (error instanceof TransportToggleCancelled || transportClient.current !== client) return;
      dispatch({ type: "error", error: errorMessage(error) });
    });
  }, []);
  useEffect(
    () => installTransportSpaceOwner(window, toggleTransportOnce, event => Boolean((event.target as HTMLElement | null)?.closest?.('[role="dialog"][aria-modal="true"], .metronome-menu'))),
    [toggleTransportOnce],
  );

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest('[role="dialog"][aria-modal="true"], .metronome-menu')) return;
      const editing = Boolean(target?.closest("input:not([type='range']), textarea, select, [contenteditable]:not([contenteditable='false'])"));
      const isCmdOrCtrl = event.metaKey || event.ctrlKey;
      if (!editing && !event.isComposing && (event.metaKey || event.ctrlKey) && event.shiftKey && !event.altKey && event.key.toLowerCase() === "k") {
        event.preventDefault();
        if (!event.repeat) setMusicalTypingOpen(open => !open);
        return;
      }
      if (!event.isComposing && isPrimaryShortcut(event, "f")) {
        event.preventDefault();
        setBrowserTab("loops");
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

      // Space is handled by installTransportSpaceOwner (capture phase), not here.
      if (event.code === "Space" || event.key === " ") return;

      if (event.key.toLowerCase() === "r" && !isCmdOrCtrl && !event.shiftKey) {
        event.preventDefault();
        void toggleRecording();
        return;
      }

      if (isCmdOrCtrl && event.key.toLowerCase() === "z") {
        event.preventDefault();
        if (!historyMoveActive.current) void run(() => invokeHistoryMove(event.shiftKey ? "redo" : "undo"));
        return;
      }

      if (isCmdOrCtrl && !event.shiftKey && event.key.toLowerCase() === "y") {
        event.preventDefault();
        if (!historyMoveActive.current) void run(() => invokeHistoryMove("redo"));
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

      if (isCmdOrCtrl && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "d") {
        if (event.defaultPrevented || target?.closest(".piano-roll-container")) return;
        event.preventDefault();
        pendingTimelineSource.current = "keyboard";
        if (selectedClipIds.size > 0) timelineRef.current?.duplicate();
        else void duplicateTracks();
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
          toggleTracks(selectedTrack, "mute", "keyboard");
        }
        return;
      }

      if (event.key.toLowerCase() === "l" && !isCmdOrCtrl && !event.shiftKey) {
        event.preventDefault();
        void toggleLoop("keyboard");
        return;
      }

      const zoomAction = editorZoomActionForKey(event);
      if (zoomAction) {
        event.preventDefault();
        zoomEditor(zoomAction);
        return;
      }

      if ((event.key === "0" || event.key === "Home") && !isCmdOrCtrl && !event.shiftKey) {
        event.preventDefault();
        void controlTransport("seek");
        return;
      }

      if (event.shiftKey && event.key.toLowerCase() === "f") {
        event.preventDefault();
        zoomEditor("fit");
        return;
      }

      if (event.key === "?") {
        event.preventDefault();
        setShowShortcutsHelp(prev => !prev);
        return;
      }

      if (isCmdOrCtrl && event.key.toLowerCase() === "k") {
        event.preventDefault();
        paletteZoomFocus.current = document.activeElement;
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
          requestAnimationFrame(() => browserToggleRef.current?.focus());
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [controlTransport, run, invokeHistoryMove, saveProject, ui.transport, ui.project?.transport, toggleRecording, selectedTrackId, selectedClipIds, duplicateTracks, toggleTracks, tracks, applyBatch, toggleLoop, refresh, isExporting, isCaptureActive, openSettings, browserOpen, setLibraryOpen, zoomEditor]);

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
                  {draft.loss_plugins && draft.loss_plugins.length > 0 && (
                    <p className="proposal-loss-warning">
                      {t("partner.proposalLossWarning", { plugins: draft.loss_plugins.join(", ") })}
                    </p>
                  )}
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
                          invoke("adopt_draft", { draftId: draft.draft_id, acknowledgedWarning: draft.destructive }),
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

  const pianoRegions = useMemo(() => selectedPianoRegions(tracks, selectedClipIds), [tracks, selectedClipIds]);
  const pianoClip = selectedClip?.clip.content.type === "midi" ? selectedClip : (() => {
    const clip = pianoRegions.at(-1)?.clip;
    const track = tracks.find(track => track.clips.some(candidate => candidate.clip_id === clip?.clip_id));
    return clip && track ? { clip, track } : null;
  })();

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
    return applyBatch({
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
    }, "ui", undefined, ui.project?.revision);
  };

  const cancelSendGain = (source: string, destination: string, sourceOutput?: PluginBusPort | null, destinationInput?: PluginBusPort | null) => {
    setSendsDraft(current => {
      const next = { ...current };
      delete next[sendRouteKey(source, destination, sourceOutput, destinationInput)];
      return next;
    });
  };

  const toggleSendPreFader = (send: SendRoute) => {
    return applyBatch({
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
    }, "ui", undefined, ui.project?.revision);
  };

  const toggleSendEnabled = (send: SendRoute) => {
    return applyBatch({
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
    }, "ui", undefined, ui.project?.revision);
  };

  const removeSendRoute = (send: SendRoute) => {
    // App owns mutation errors. TrackSends must not turn a quiet cancellation
    // (false) into its local operation-failed message.
    return applyBatch({
      label: t("cmd.removeSend"),
      commands: [{
        kind: "remove_send",
        payload: {
          source: send.source,
          destination: send.destination,
        },
      }],
    }, "ui", undefined, ui.project?.revision).then(() => {});
  };

  const addSendRoute = (
    source: string,
    destination: string,
    destination_input?: PluginBusPort | null,
    source_output?: PluginBusPort | null,
  ) => {
    const reason = sendCreationError(source, destination, tracks, ui.project?.sends ?? [],
      destination_input, source_output, pluginBusLayouts);
    if (reason) return { error: t(reason) };
    return applyBatch({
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
    }, "ui", undefined, ui.project?.revision);
  };

  // Both commands belong to one transaction and one Undo entry (ADR-0003).
  const createBusSend = (source: string) => {
    if (!tracks.some(track => track.track_id === source && track.kind !== "master")) {
      return { error: t("send.invalidRoute") };
    }
    const destination = crypto.randomUUID();
    let number = 1;
    const busName = () => `${t("track.kindBus")} ${number}`;
    while (tracks.some(track => track.name === busName())) number += 1;
    return applyBatch({
      label: t("send.createBus"),
      commands: [
        { kind: "add_track", payload: { id: destination, kind: "bus", name: busName() } },
        { kind: "upsert_send", payload: { source, destination, gain: 0, enabled: true,
          pre_fader: false, source_output: null, destination_input: null } },
      ],
    }, "ui", undefined, ui.project?.revision);
  };

  const updateSendRoute = (
    send: SendRoute,
    newSourceOutput?: PluginBusPort | null,
    newDestinationInput?: PluginBusPort | null,
    destination = send.destination,
  ) => {
    const sourceOutput = newSourceOutput !== undefined ? newSourceOutput : send.source_output;
    const destinationInput = newDestinationInput !== undefined ? newDestinationInput : send.destination_input;
    const reroute = destination !== send.destination;
    const reason = sendCreationError(send.source, destination, tracks, ui.project?.sends ?? [],
      destinationInput, sourceOutput, pluginBusLayouts, !reroute);
    if (reason) return { error: t(reason) };
    return applyBatch({
      label: t("cmd.updateSendRoute"),
      commands: [...(reroute ? [{ kind: "remove_send" as const, payload: { source: send.source, destination: send.destination } }] : []), {
        kind: "upsert_send",
        payload: {
          source: send.source,
          destination,
          gain: send.gain,
          enabled: send.enabled,
          pre_fader: send.pre_fader,
          source_output: newSourceOutput !== undefined ? newSourceOutput : (send.source_output ?? null),
          destination_input: newDestinationInput !== undefined ? newDestinationInput : (send.destination_input ?? null),
        },
      }],
    }, "ui", undefined, ui.project?.revision);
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
  const undoPartnerChanges = (group: string) => void run(async () => {
    const current = await invoke<DesktopState>("query_state");
    if (current.revision !== ui.project?.revision || !current.can_undo || current.history[0]?.undo_group?.id !== group) return;
    await invokeHistoryMove("undo", current.revision);
  });
  const openPartnerSettings = (provider?: SetupTarget) => void openSettings("ai", provider);
  const savePartnerModel = async (ai: PartnerAiSettings) => {
    const latest = appSettingsRef.current;
    if (!latest || savingPartnerModel.current || aiRequestGateRef.current.hasActive()) return false;
    savingPartnerModel.current = true;
    try { return await persistSettings({ ...latest, ai }, false, true); }
    finally { savingPartnerModel.current = false; }
  };

  const newPartnerConversation = () => {
    if (aiGenerating || externalBusy || savingPartnerModel.current) return;
    setChoosingPartner(true);
    setAiError(null);
  };
  const resetPartnerDraft = () => {
    setChatMessages([]); setAiPrompt(""); setLastPrompt(""); setAiError(null);
  };
  const choosePartnerService = async (service: AiService) => {
    if (savingPartnerModel.current || aiGenerating || externalBusy || settingsBusy) return;
    savingPartnerModel.current = true;
    try {
      const latest = appSettingsRef.current;
      if (!latest) return;
      const current = latest.ai ?? DEFAULT_AI;
      const models = await listModels(service, { retryCredential: true });
      const model = models.find(model => sameProvider(current.provider, service.id) && model.id === current.model) ?? models[0];
      if (!model) { setAiError(t("partF.noModels")); return; }
      if (!await persistSettings({ ...latest, ai: { ...withAiProvider(current, service.id), endpoint: service.endpoint, model: model.id } }, false, true)) { setAiError(t("aiP.connectionFailed")); return; }
      resetPartnerDraft(); setPartnerBackend("builtin"); setChoosingPartner(false);
    } catch { setAiError(t("aiP.connectionFailed")); }
    finally { savingPartnerModel.current = false; }
  };
  const choosePartnerAgent = (agent: AcpAgent, newSession: boolean) => {
    if (externalBusy || aiGenerating || savingPartnerModel.current) return;
    if (newSession && connectedAgents[agent]) setNewAgentSession(previous => ({ ...previous, [agent]: (previous[agent] ?? 0) + 1 }));
    resetPartnerDraft(); setChoosingPartner(false); setPartnerBackend(agent); setContextOpen(true); setContextTab("partner");
  };
  const showPartnerChooser = choosingPartner || (partnerBackend === "builtin" && !appSettings?.ai?.model);
  const partnerTitle = showPartnerChooser ? t("aiP.newChat") : partnerBackend === "builtin"
    ? chatMessages.find(message => message.role === "user")?.content || aiServices(appSettings?.ai).find(service => sameProvider(service.id, appSettings?.ai?.provider))?.name
    : acpAgentLabel(partnerBackend);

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
        provider: ai.provider ? providerKey(ai.provider) : undefined,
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
    if (!prompt || savingPartnerModel.current || aiRequestGateRef.current.hasActive()) return;

    const ai = appSettingsRef.current?.ai;
    if (!ai?.provider) {
      setAiError(t("ai.errorNotConfigured"));
      return;
    }

    const provider = ai.provider;
    const endpoint = ai.endpoint;
    const model = ai.model;

    if (!model || model.trim() === "") {
      setAiError(t("ai.errorModelRequired"));
      return;
    }


    const userMsgId = crypto.randomUUID();
    const newUserMsg: ChatMessage = {
      id: userMsgId,
      role: "user",
      content: prompt,
      provider: providerKey(provider),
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
      provider: providerKey(provider),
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
      });

      if (!aiRequestGateRef.current.isCurrent(reqId)) return;

      const modelMsg: ChatMessage = {
        id: `assistant-${reqId}`,
        role: "model",
        content: localizedRouterFallback(res.route, t) ?? res.response.text,
        provider: providerKey(provider),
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
        ? { ...modelMsg, plan: message.plan, activity: finalizeActivity(message.activity) }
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
  const loopIndexRefreshFailed = loopIndexStatus?.retry_pending === true
    && loopIndexStatus.last_error === "index_refresh_failed: loop library refresh failed";
  const builtinEffects = builtinEffectBrowserEntries(t);
  const builtinInstruments = builtinInstrumentBrowserEntries(t);
  type PaletteGroup = "transport" | "edit" | "view" | "app" | "partner";
  const paletteItem = (group: PaletteGroup, labelKey: MessageKey, icon: IconName, action: () => void, options: { shortcut?: string; disabled?: boolean; label?: string } = {}) => ({
    group, label: options.label ?? t(labelKey), keywords: defaultT(labelKey), icon, action, shortcut: options.shortcut, disabled: options.disabled,
  });
  const isPlaying = (transport ?? ui.project?.transport)?.playing ?? false;
  const cannotSwitchProject = ui.busy || isExporting || isCaptureActive || !!importActivity || aiGenerating || !!ui.project?.recording.recording || recordingTakePending;
  // Count-in is shared by the metronome menu and the palette; it is locked while recording.
  const countInLocked = ui.busy || isCaptureActive || !!ui.project?.recording.recording;
  const setCountIn = (countInBars: number) => {
    if (countInLocked) return;
    void run(() => invoke("arm_recording", {
      track: ui.project?.recording.armed_track ?? null,
      inputSource: ui.project?.recording.input_source ?? null,
      ...(ui.project?.recording.capture_channels === 2 ? { captureChannels: 2 } : {}),
      countInBars,
    }));
  };
  const paletteCommands = [
    paletteItem("transport", isPlaying ? "transport.stop" : "transport.play", isPlaying ? "stop" : "play", () => void controlTransport(isPlaying ? "stop" : "play"), { shortcut: shortcutHint("play") }),
    paletteItem("transport", "transport.record", "record", () => void toggleRecording(), { shortcut: shortcutHint("record"), disabled: !ui.project?.recording.recording && !recordingTakePending && !recordTargetTrack }),
    paletteItem("transport", "transport.returnToStart", "start", () => void controlTransport("seek"), { shortcut: shortcutHint("home") }),
    paletteItem("transport", "transport.loop", "loop", () => void toggleLoop(), { shortcut: shortcutHint("loop") }),
    paletteItem("transport", "transport.metronome", "metronome", () => void toggleMetronome()),
    ...COUNT_IN_OPTIONS.map((key, bars) => paletteItem("transport", "cmd.countInOption", "metronome", () => setCountIn(bars), {
      label: t("cmd.countInOption", { length: t(key) }), disabled: countInLocked,
    })),
    paletteItem("edit", "transport.undo", "undo", () => void run(() => invokeHistoryMove("undo")), { shortcut: shortcutHint("undo"), disabled: !ui.project?.can_undo }),
    paletteItem("edit", "transport.redo", "redo", () => void run(() => invokeHistoryMove("redo")), { shortcut: shortcutHint("redo"), disabled: !ui.project?.can_redo }),
    paletteItem("edit", "shortcuts.split", "cut", () => timelineRef.current?.split(), { shortcut: shortcutHint("split"), disabled: selectedClipIds.size === 0 }),
    paletteItem("edit", "trackBulk.duplicateWithClips", "copy", () => void duplicateTracks(undefined, true), { disabled: ui.busy || !tracks.some(track => selectedTrackIds.has(track.track_id) && track.kind !== "master") }),
    paletteItem("edit", "trackBulk.duplicate", "copy", () => void duplicateTracks(), { shortcut: shortcutHint("duplicate"), disabled: ui.busy || !tracks.some(track => selectedTrackIds.has(track.track_id) && track.kind !== "master") }),
    paletteItem("edit", "shortcuts.duplicate", "copy", () => timelineRef.current?.duplicate(), { shortcut: shortcutHint("duplicate"), disabled: selectedClipIds.size === 0 }),
    paletteItem("edit", "shortcuts.delete", "delete", () => timelineRef.current?.remove(), { shortcut: shortcutHint("delete"), disabled: selectedClipIds.size === 0 }),
    paletteItem("edit", "cmd.importAudio", "importFile", () => void chooseAndImportFiles()),
    paletteItem("edit", "cmd.addAudioTrack", "audio", () => void addAudioTrack()),
    paletteItem("edit", "cmd.addMidiTrackAction", "instrument", () => void addMidiTrack()),
    ...(selectedTrack?.kind === "midi" ? [paletteItem("edit", "cmd.createMidiClip", "instrument", () => void createMidiClip(selectedTrack.track_id, transport?.position_sample ?? 0))] : []),
    paletteItem("view", "musicalTyping.title", "keyboard", () => setMusicalTypingOpen(open => !open), { shortcut: "⌘/Ctrl ⇧ K" }),
    paletteItem("view", "timeline.zoomIn", "plus", () => zoomEditor("in", paletteZoomFocus.current), { shortcut: "+" }),
    paletteItem("view", "timeline.zoomOut", "minus", () => zoomEditor("out", paletteZoomFocus.current), { shortcut: "−" }),
    paletteItem("view", "shortcuts.fit", "expand", () => zoomEditor("fit", paletteZoomFocus.current), { shortcut: shortcutHint("fit") }),
    paletteItem("view", "piano.zoomInVertical", "plus", () => zoomEditor("inY", paletteZoomFocus.current), { shortcut: shortcutHint("zoomVertical"), disabled: !hasEditorZoom(paletteZoomFocus.current) }),
    paletteItem("view", "piano.zoomOutVertical", "minus", () => zoomEditor("outY", paletteZoomFocus.current), { shortcut: chordLabel({ alt: true, keys: ["−"] }), disabled: !hasEditorZoom(paletteZoomFocus.current) }),
    paletteItem("view", "shortcuts.toggleEditor", "collapse", () => setBottomOpen(open => !open), { shortcut: shortcutHint("editor") }),
    paletteItem("view", browserOpen ? "cmd.hideLibraryBrowser" : "cmd.showLibraryBrowser", "sidebar", () => setLibraryOpen(!browserOpen), { shortcut: shortcutHint("browser") }),
    paletteItem("view", "shortcuts.title", "keyboard", () => setShowShortcutsHelp(true), { shortcut: shortcutHint("help") }),
    paletteItem("app", "hub.backToHub", "home", () => { if (!cannotSwitchProject) void run(() => invoke("return_to_startup_hub")); }, { disabled: cannotSwitchProject }),
    paletteItem("app", "cmd.saveProject", "save", () => void saveProject(), { shortcut: shortcutHint("save") }),
    ...(projectIsDirectory ? [paletteItem("app", "cmd.convertToSingleFile", "save", () => void convertToSingleFile())] : []),
    paletteItem("app", "app.saveAsTemplate", "template", () => setShowSaveTemplate(true)),
    paletteItem("app", "transport.exportWav", "exportFile", () => setShowExportDialog(true)),
    paletteItem("app", "midiExport.menu", "exportFile", openMidiExport, { disabled: !canOpenMidiExport }),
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
    "project.save_template": () => { if (!ui.busy && !isSaving) setShowSaveTemplate(true); },
    "transport.export": () => { if (!ui.busy) setShowExportDialog(true); },
    "project.export_midi": openMidiExport,
    "edit.undo": () => { if (!ui.busy && ui.project?.can_undo) void run(() => invokeHistoryMove("undo")); },
    "edit.redo": () => { if (!ui.busy && ui.project?.can_redo) void run(() => invokeHistoryMove("redo")); },
    "transport.play": () => { if (!ui.busy) void controlTransport(transport?.playing ? "stop" : "play"); },
    "transport.stop": () => { void controlTransport("stop"); },
    "transport.record": () => { if (!ui.busy) void toggleRecording(); },
    "view.toggle_left_sidebar": () => setLibraryOpen(!browserOpen),
    "view.toggle_right_sidebar": () => contextDockVisible ? closeContext() : revealContextPanel(contextTab),
    "view.toggle_bottom_panel": () => setBottomOpen(open => !open),
    "view.partner": () => revealContextPanel("partner"),
    "view.settings": () => { void openSettings(); },
    "view.zoom_in": () => zoomEditor("in"),
    "view.zoom_out": () => zoomEditor("out"),
    "view.zoom_fit": () => zoomEditor("fit"),
    "view.zoom_in_vertical": () => zoomEditor("inY"),
    "view.zoom_out_vertical": () => zoomEditor("outY"),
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

  const savePending = ui.project.has_unsaved_changes || ui.project.plugin_state_capture_incomplete || ui.project.plugin_state_capture_deferred;
  const saveLabel = isSaving || isCaptureActive ? t("app.saving") : ui.project.plugin_state_capture_incomplete ? t("topbar.pluginStateIncomplete") : ui.project.plugin_state_capture_deferred ? t("topbar.pluginStatePending") : ui.project.has_unsaved_changes ? t("topbar.unsaved") : t("topbar.saved");
  const saveStatusHelp = isCaptureActive ? t("topbar.pluginStateCapturingHelp") : ui.project.plugin_state_capture_incomplete ? t("topbar.pluginStateIncompleteHelp") : ui.project.plugin_state_capture_deferred ? t("topbar.pluginStatePendingHelp") : undefined;

  const contextDockVisible = contextOpen && !(browserOpen && isNarrow);
  const contextAvailableWidth = windowWidth - (browserOpen ? browserWidth + 8 : 0);
  const displayedContextWidth = constrainContextWidth(contextWidth, contextAvailableWidth);
  const displayedContextMaxWidth = constrainContextWidth(600, contextAvailableWidth);
  const columns = `${browserOpen ? `${browserWidth}px 8px` : "0px 0px"} minmax(0, 1fr) ${contextDockVisible ? `8px ${displayedContextWidth}px` : "0px 0px"}`;
  const showLeftResizer = browserOpen;
  const showRightResizer = contextDockVisible;
  const sections = songMap(ui.project).sections;
  const visibleSectionId = sections.some(section => section.id === selectedSectionId) ? selectedSectionId : null;

  const detailVisible = bottomOpen && activeBottomTab !== null;
  const recording = ui.project.recording;
  const inputLocked = ui.busy || recording.recording || recordingTakePending || isCaptureActive;
  const replaceInsertPlugin = (track: TrackDetail, effect: TrackDetail["effects"][number], plugin: PluginCatalogEntry) => {
    if (ui.busy || !ui.project || !plugin.enabled || !plugin.available) return;
    const index = track.effects.findIndex(item => item.id === effect.id);
    if (index < 0) return;
    const insert = makeInsertPluginCommand(track.track_id, plugin.id, crypto.randomUUID(), index, plugin.name, t);
    const remove = makeRemoveEffectsCommand(track.track_id, [effect.id], insert.label);
    void applyBatch({ label: insert.label, commands: [...remove.commands, ...insert.commands] }, "ui", undefined, ui.project.revision);
  };

  const renderStrip = (track: TrackDetail, surface: "mixer" | "inspector", nameField?: React.ReactNode) => {
    const stripId = `${surface}:${track.track_id}`;
    const armed = recording.armed_track === track.track_id;
    return (
      <article key={track.track_id} className={`strip-channel ${surface === "mixer" ? "channel-strip" : "inspector-strip"}${track.kind === "master" ? " master-strip" : ""}${surface === "mixer" && selectedTrackIds.has(track.track_id) ? " selected" : ""}`} style={{ borderTopColor: resolveTrackColor(track.track_id, trackColors) }}
        tabIndex={0} aria-current={selectedTrackId === track.track_id ? "true" : undefined}
        onClick={event => { if (!isTrackControl(event.target)) selectTrackOnSurface(track.track_id, event, mixerTracks); }}
        onKeyDown={event => { if (event.key === "Enter" && event.target === event.currentTarget) { event.preventDefault(); selectTrackOnSurface(track.track_id, event, mixerTracks); } }}>
        <div className="strip-header">
          {nameField ? <div className="ci-track-identity">{nameField}</div> : renamingStripId === stripId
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
            : <button type="button" className="strip-name" title={`${track.name} (${t("mixer.renameHintKeys")})`} onDoubleClick={() => setRenamingStripId(stripId)} onKeyDown={event => {
                if (event.key === "Enter" || event.key === "F2") { event.preventDefault(); event.stopPropagation(); setRenamingStripId(stripId); }
              }}>{track.name}</button>}
        </div>
        <ChannelStripInserts
          track={track}
          input={track.kind === "audio" ? <StripAudioInput track={track} recording={recording} devices={inputDevices}
            disabled={inputLocked} onChange={(source, channels) => void run(() => armTrack(track, source, channels), false)} /> : undefined}
          onReplace={(effect, plugin) => replaceInsertPlugin(track, effect, plugin)}
          busy={ui.busy}
          getEffectDisplayName={(effect) => getEffectDisplayName(effect, pluginNames, t)}
          openingPluginEditorId={openingPluginEditorId}
          catalog={pluginNames}
          builtinEffects={builtinEffects}
          builtinInstruments={builtinInstruments}
          effectBrowserOpen={effectBrowser?.surface === surface && effectBrowser.trackId === track.track_id}
          onSetEffectBrowserOpen={open => setEffectBrowser(open ? { surface, trackId: track.track_id } : null)}
          onInsertPlugin={(trackId, plugin) => {
            if (ui.busy) return;
            setSelectedTrackId(trackId);
            handleInsertPluginFromCatalog(plugin, false, trackId);
          }}
          onOpenEditor={(trackId, effectId) => {
            setSelectedTrackId(trackId);
            void handleOpenPluginEditor(effectId);
          }}
          onToggleBypass={(tTrack, eEffect) => {
            if (!ui.busy) toggleEffectEnabled(tTrack, eEffect);
          }}
          onAddEffect={(trackId) => {
            setSelectedTrackId(trackId);
            setSelectedClipIds(new Set());
            setLastSelectedClipId(null);
          }}
          onRemoveEffect={(tTrack, effect) => {
            if (ui.busy || !ui.project) return;
            void applyBatch(makeRemoveEffectsCommand(
              tTrack.track_id,
              [effect.id],
              t("cmd.removeEffectNamed", { effect: effect.plugin_id.id }),
            ), "ui", undefined, ui.project.revision);
          }}
          onReorderEffects={(tTrack, effects, moved) => {
            if (ui.busy || !ui.project) return;
            void applyBatch(makeReorderEffectChainCommand(
              tTrack,
              effects,
              t("cmd.moveEffectNamed", { effect: moved.plugin_id.id }),
            ), "ui", undefined, ui.project.revision);
          }}
          isInstrument={(effect) => isInstrumentEffect(effect, pluginNames)}
          isRoleKnown={(effect) => isEffectRoleKnown(effect, pluginNames)}
          cardRef={surface === "inspector" ? undefined : (id, node) => {
            if (node) pluginHealthCardsRef.current.set(id, node);
            else pluginHealthCardsRef.current.delete(id);
          }}
          renderExtras={(effect) => {
            const health = track.plugin_health.find((item) => item.instance_id === effect.id);
            return (
              <>
                {canRetryPlugin(health?.status ?? "available") && <button type="button" disabled={ui.busy} ref={surface === "inspector" ? undefined : (node) => {
                  if (node) pluginHealthRetryButtonsRef.current.set(effect.id, node);
                  else pluginHealthRetryButtonsRef.current.delete(effect.id);
                }} onClick={(event) => {
                  event.stopPropagation();
                  void run(() => invoke("reinstantiate_plugins", { instanceId: effect.id }));
                }}>{t("device.retry")}</button>}
              </>
            );
          }}
        />
        {track.kind === "master" ? (
          <details className="master-detail-dock" onClick={event => event.stopPropagation()}>
            <summary>{t("track.kindMaster")}</summary>
            <div className="master-extra-meters">
              <MasterMeter />
              <SpectrumAnalyzer fluid width={140} height={80} />
            </div>
          </details>
        ) : (
          <div className="mixer-routing">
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
              onCreateBusSend={createBusSend}
              disabled={ui.busy}
              onUpdateSendRoute={updateSendRoute}
            />
          </div>
        )}
        <div className="mixer-output-row" role="group" aria-label={`${t("device.output")}: ${outputLabel(track)}`}>
          <span>{t("device.output")}</span>
          <strong>{outputLabel(track)}</strong>
        </div>
        <TrackChannelControls
          track={track}
          variant="compact"
          mixerPlaying={transport?.playing ?? false}
          gain={pendingMix[track.track_id]?.gain ?? track.gain_db}
          pan={pendingMix[track.track_id]?.pan ?? track.pan}
          mute={track.mute}
          solo={track.solo}
          meter
          busy={ui.busy}
          onPreviewGain={gain => previewMix(track, "volume", gain)}
          onCommitGain={value => commitMix(track, "volume", value)}
          onCancelGain={() => cancelMix(track, "volume")}
          onPreviewPan={pan => previewMix(track, "pan", pan)}
          onCommitPan={value => commitMix(track, "pan", value)}
          onCancelPan={() => cancelMix(track, "pan")}
          onToggleMute={() => toggleTracks(track, "mute")}
          onToggleSolo={() => toggleTracks(track, "solo")}
        >
          {(track.kind === "audio" || track.kind === "midi") && <button type="button"
            className={`track-channel-button record-arm${armed ? " active" : ""}`} disabled={inputLocked}
            aria-pressed={armed} aria-label={t(armed ? "track.disarmAriaLabel" : "track.armAriaLabel", { name: track.name })}
            title={t(armed ? "track.disarmAriaLabel" : "track.armAriaLabel", { name: track.name })}
            onClick={event => { event.stopPropagation(); void run(() => armTrack(track), false); }}>R</button>}
          {track.kind === "audio" && <button type="button" className="track-channel-button input-monitor" disabled
            aria-label={t("track.monitorUnavailable")} title={t("track.monitorUnavailable")}>I</button>}
        </TrackChannelControls>
      </article>
    );
  };

  return (
    <main
      className={`app-shell song-map-shell detail-${bottomOpen && activeBottomTab ? activeBottomTab : "hidden"} profile-${layoutProfile}${contextDockVisible ? " context-open" : " context-closed"}${browserOpen ? " browser-open" : " browser-closed"}`}
      style={{ gridTemplateColumns: columns }}
    >
        {musicalTypingOpen && <MusicalTypingHost key={projectSessionKey}
          trackId={selectedTrack?.track_id ?? null}
          trackName={selectedTrack?.name ?? "—"}
          instanceId={selectedTrack?.effects.find(effect => effect.enabled && isInstrumentEffect(effect, pluginNames))?.id ?? null}
          instrumentName={selectedTrack?.effects.filter(effect => effect.enabled && isInstrumentEffect(effect, pluginNames)).map(effect => getEffectDisplayName(effect, pluginNames, t)).join(", ") || "—"}
          recordingSession={ui.project.recording.recording && ui.project.recording.input_source === "midi-inject" && ui.project.recording.armed_track === selectedTrack?.track_id ? ui.project.recording.recording_session_id ?? "active" : null}
          onArm={!ui.project.recording.recording && selectedTrack?.kind === "midi" ? () => void run(async () => {
            await invoke("arm_recording", { track: selectedTrack.track_id, inputSource: "midi-inject", countInBars: 0 });
          }) : undefined}
          onClose={() => setMusicalTypingOpen(false)}
        />}
        <div className="workspace-toolbar">
        <header className="topbar">
          <div>
            <div className="brand-row"><AppIcon /><h1>Float</h1>{savePending && <span className="project-unsaved-dot" role="img" aria-label={t("topbar.unsaved")} title={t("topbar.unsaved")} />}</div>
          </div>
        </header>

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
          <TransportDisplay project={ui.project} transport={transport} onRevealKeyLane={() => setChordLaneOpen(true)}
            meterDisabled={ui.busy || isCaptureActive}
            onMeterCommit={(command, baseRevision) => {
              void applyBatch({ label: t("propG.meter"), commands: [command] }, "ui", undefined, baseRevision);
            }} tempoInput={
            <TransportTempoInput label={t("transport.tempo")} tempoBpm={ui.project.tempo_bpm}
              tempoChanges={ui.project.tempo_changes} playheadSample={transport?.position_sample ?? 0} busy={ui.busy}
              onInvalid={() => dispatch({ type: "error", error: t("transport.invalidTempo") })}
              onCommit={command => applyBatch({ label: t("cmd.setTempoBpm", { bpm: command.payload.bpm }), commands: [command] })} />
          } />
          <button className={`transport-loop${transport?.loop_enabled ? " active" : ""}`}
            disabled={ui.busy || isCaptureActive} onClick={() => void toggleLoop()}
            aria-pressed={transport?.loop_enabled ?? false}
            title={`${t("transport.loop")} (${shortcutHint("loop")})${(transport?.loop_end ?? 0) <= (transport?.loop_start ?? 0) ? ` · ${t("transport.loopRangeHint")}` : ""}`}>
            <Icon name="loop" /><span className="sr-only">{t("transport.loop")}</span>
          </button>
          <MetronomeControl enabled={transport?.metronome_enabled ?? false} disabled={ui.busy || isCaptureActive}
            recording={ui.project.recording.recording} countInBars={ui.project.recording.count_in_bars}
            onToggle={() => void toggleMetronome()}
            onCountIn={setCountIn} onSettings={() => void openSettings("audio")}
            volume={appSettings?.audio.metronome_volume ?? transport?.metronome_volume}
            onVolume={changeMetronomeVolume} onVolumeCommit={commitMetronomeVolume} />
        </nav>
        <div className="toolbar-actions">
          <div className="transport-group transport-actions">
            <button
              className="transport-icon-button"
              disabled={!ui.project.can_undo || ui.busy}
              title={`${t("transport.undo")} (${shortcutHint("undo")})`}
              onClick={() => void run(() => invokeHistoryMove("undo"))}
            >
              <Icon name="undo" /><span className="sr-only">{t("transport.undo")}</span>
            </button>
            <button
              className="transport-icon-button"
              disabled={!ui.project.can_redo || ui.busy}
              title={`${t("transport.redo")} (${shortcutHint("redo")})`}
              onClick={() => void run(() => invokeHistoryMove("redo"))}
            >
              <Icon name="redo" /><span className="sr-only">{t("transport.redo")}</span>
            </button>
          </div>
          <div className="topbar-actions">
            <button ref={browserToggleRef} className="library-toggle" title={t("browser.title")} aria-label={t("browser.title")} aria-expanded={browserOpen} aria-pressed={browserOpen} onClick={() => setLibraryOpen(!browserOpen)}><Icon name="sidebar" /></button>
            <button ref={bottomToggleRef} className="dock-toggle" aria-controls="bottom-editor-content" aria-expanded={bottomOpen} aria-pressed={bottomOpen} aria-label={t(bottomOpen ? "layout.hideEditor" : "layout.showEditor")} title={`${t(bottomOpen ? "layout.hideEditor" : "layout.showEditor")} (${shortcutHint("editor") ?? "⌘J"})`} onClick={() => setBottomOpen(open => !open)}><Icon name="panelBottom" /></button>
            <button className="context-toggle" title={t("layout.contextPanels")} aria-label={t("layout.contextPanels")} aria-expanded={contextDockVisible} aria-pressed={contextDockVisible} onClick={event => contextDockVisible ? closeContext() : revealContextPanel(contextTab, event.currentTarget)}><Icon name="sidebarRight" /></button>
          </div>
        </div>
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

        </div>
      {showAddTrack && <AddTrackModal masterExists={existingMasterId !== null} onClose={() => setShowAddTrack(false)} onChoose={async kind => {
        const added = kind === "audio" ? await addAudioTrack() : kind === "master" ? await addOrSelectMasterTrack() : await addMidiTrack();
        if (added) { setBrowserTab("inspector"); setLibraryOpen(true); }
        return added;
      }} />}
      {showProjectStart && tracks.length === 0 && (
        <ProjectStart
          busy={ui.busy}
          onRecord={() => { setShowProjectStart(false); void startRecordingFromEmpty(); }}
          onBeat={() => void startBeatProject()}
          onImport={() => { setShowProjectStart(false); void chooseAndImportFiles(); }}
          onMix={() => { setShowProjectStart(false); void chooseAndImportFiles(); }}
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
        requestAnimationFrame(() => browserToggleRef.current?.focus());
      }}>
        <div className="context-header browser-header">
          <PanelTabs<typeof browserTab> className="browser-tabs" label={t("browser.categoriesAriaLabel")} idPrefix="browser"
            active={browserTab} onSelect={tab => { setBrowserTab(tab); setEffectBrowser(null); }} controls={tab => tab === "inspector" ? "browser-panel-inspector" : "browser-results"} tabs={[
              { id: "inspector", label: t("context.tabInspector") },
              { id: "loops", label: t("browser.loops") }, { id: "sections", label: t("song.sections") },
            ]} />
        </div>
        {browserTab === "loops" && <div className="browser-search-row">
          <label className="search-field">
            <Icon name="search" />
            <input ref={browserSearchRef} type="search" aria-label={t("browser.searchPlaceholder")}
              value={browserQuery} onChange={event => updateBrowserQuery(event.target.value)} placeholder={t("loopE.search")} />
            {browserQuery ? <button type="button" className="browser-search-clear" aria-label={t("plugins.clearSearch")} onClick={() => { updateBrowserQuery(""); browserSearchRef.current?.focus(); }}><Icon name="close" size={14} /></button> : <kbd>{primaryShortcutLabel("F")}</kbd>}
          </label>
        </div>}
        <div id="browser-results" className={`browser-tree browser-content-${browserTab}`} role={browserTab === "inspector" ? undefined : "tabpanel"} aria-labelledby={`browser-tab-${browserTab}`} aria-label={browserTab === "inspector" ? t("context.tabInspector") : browserTab === "sections" ? t("song.sections") : t("browser.loops")}>
          {browserTab === "sections" && <SectionNavigator project={ui.project} selectedId={visibleSectionId} onSelect={sectionNavigation.select} busy={ui.busy}
            onPlay={section => sectionNavigation.select(section, true)} onRepeat={sectionNavigation.toggleRepeat}
            ownedLoop={sectionNavigation.ownedLoop} transportDisabled={!canMoveSection || sectionNavigation.pending || ui.busy}
            onAdd={name => applyBatch({ label: t("cmd.addSectionNamed", { name }), commands: [{ kind: "add_marker", payload: { marker_id: crypto.randomUUID(), name, position: { type: "absolute", start: transport?.position_sample ?? 0 } } }] })} />}
        {browserTab === "inspector" && (
          <div id="browser-panel-inspector" role="tabpanel" aria-labelledby="browser-tab-inspector"><ContextInspector
            channelStrip={name => selectedTrack && <div className="inspector-strips" data-testid="ci-track-channel-controls">
              <div className="strip-bank">
                {renderStrip(selectedTrack, "inspector", name)}
                {selectedTrack.kind !== "master" && tracks.filter(item => item.kind === "master").map(item => renderStrip(item, "inspector"))}
              </div>
            </div>}
            selection={(
              selectedTrack
                ? selectedClip?.track.track_id === selectedTrack.track_id
                  ? { kind: "clip", ...selectedClip }
                  : { kind: "track", track: selectedTrack }
                : { kind: "none" }
            ) satisfies InspectorSelection}
            sampleRate={ui.project.sample_rate}
            meterSegments={ui.project.meter_segments}
            outputLabel={selectedTrack ? outputLabel(selectedTrack) : undefined}
            trackColor={selectedTrack ? resolveTrackColor(selectedTrack.track_id, trackColors) : undefined}
            recording={selectedTrack && (selectedTrack.kind === "audio" || selectedTrack.kind === "midi") ? {
              armed: ui.project.recording.armed_track === selectedTrack.track_id,
              disabled: ui.project.recording.recording || recordingTakePending || isCaptureActive,
              inputSource: compatibleInput(selectedTrack, ui.project.recording.input_source),
              inputDevices: inputDevices.filter(device => device.id.startsWith("midir:") === (selectedTrack.kind === "midi")),
              onArm: () => void run(() => armTrack(selectedTrack), false),
              onInput: source => void run(() => armTrack(selectedTrack, source), false),
            } : undefined}
            busy={ui.busy}
            onApplyBatch={(batch) => {
              const command = batch.commands.length === 1 ? batch.commands[0] : undefined;
              if (command?.kind === "set_track_param" && (command.payload.value.type === "mute" || command.payload.value.type === "solo")) {
                const track = tracks.find(track => track.track_id === command.payload.track);
                if (track) return applyBatch(makeBulkTrackToggle(tracks, selectedTrackIds, track, command.payload.value.type, batch.label), "ui", "command.set_track_param", ui.project?.revision);
              }
              return applyBatch(batch, "ui", undefined, batch.commands.some(command => command.kind !== "set_effect_param") ? ui.project?.revision : undefined);
            }}
            onOpenPartner={() => revealContextPanel("partner")}
            onShowDeviceChain={() => openBottomTab("mixer")}
            mixActions={{
              gain: selectedTrack ? pendingMix[selectedTrack.track_id]?.gain ?? selectedTrack.gain_db : undefined,
              pan: selectedTrack ? pendingMix[selectedTrack.track_id]?.pan ?? selectedTrack.pan : undefined,
              preview: previewMix, commit: commitMix, cancel: cancelMix,
            }}
            pluginActions={selectedTrack ? {
              openingEditorId: openingPluginEditorId,
              getDisplayName: effect => getEffectDisplayName(effect, pluginNames, t),
              isInstrument: effect => isInstrumentEffect(effect, pluginNames),
              isRoleKnown: effect => isEffectRoleKnown(effect, pluginNames),
              onOpenEditor: effect => void handleOpenPluginEditor(effect.id),
              onToggleEnabled: effect => toggleEffectEnabled(selectedTrack, effect),
              onRemove: effect => void applyBatch(makeRemoveEffectsCommand(selectedTrack.track_id,
                [effect.id], t("cmd.removeEffectNamed", { effect: effect.plugin_id.id })), "ui", undefined, ui.project?.revision),
              onReorder: (reordered, moved) => void applyBatch(makeReorderEffectChainCommand(selectedTrack, reordered, t("cmd.moveEffectNamed", { effect: moved.plugin_id.id })), "ui", undefined, ui.project?.revision),
              renderInsertPicker: (effect, dismiss) => {
                const instrument = effect !== null && isInstrumentEffect(effect, pluginNames);
                return <PluginCatalogBrowser
                  ariaLabel={t(effect ? "mixer.replace" : "device.effectBrowser")}
                  overlay disabled={ui.busy} catalog={pluginNames}
                  builtinEntries={instrument ? builtinInstruments : builtinEffects}
                  roles={instrument ? ["instrument"] : selectedTrack.kind === "midi" ? ["effect", "midi_effect"] : ["effect"]}
                  replacement={effect ? {
                    name: getEffectDisplayName(effect, pluginNames, t),
                    id: `${effect.plugin_id.backend === "built_in" ? "builtin" : effect.plugin_id.backend}:${effect.plugin_id.id}`,
                    remove: () => {
                      dismiss();
                      void applyBatch(makeRemoveEffectsCommand(selectedTrack.track_id, [effect.id],
                        t("cmd.removeEffectNamed", { effect: effect.plugin_id.id })), "ui", undefined, ui.project?.revision);
                    },
                  } : undefined}
                  onDismiss={dismiss}
                  onInsert={plugin => {
                    dismiss();
                    if (effect) replaceInsertPlugin(selectedTrack, effect, plugin);
                    else handleInsertPluginFromCatalog(plugin, false, selectedTrack.track_id);
                  }}
                />;
              },
            } : undefined}
            instrumentControls={selectedTrack?.kind === "midi" && selectedTrack.effects.every(effect => isEffectRoleKnown(effect, pluginNames)) && !selectedTrack.effects.some(effect => isInstrumentEffect(effect, pluginNames)) ? <InstrumentCatalogPicker
              trigger={<span aria-hidden="true">+I</span>}
              ariaLabel={t("device.instrumentBrowser")}
              builtinEntries={builtinInstruments}
              catalog={pluginNames}
              disabled={ui.busy}
              onOpen={() => setEffectBrowser(null)}
              onInsert={plugin => { if (!ui.busy) handleInsertPluginFromCatalog(plugin, false, selectedTrack.track_id); }}
            /> : undefined}
            routingControls={selectedTrack && selectedTrack.kind !== "master" ? <TrackSends
              track={selectedTrack} tracks={tracks} sends={ui.project?.sends || []} sendsDraft={sendsDraft}
              layouts={pluginBusLayouts} layoutsLoading={layoutsLoading} layoutsError={layoutsError}
              onRefreshLayouts={refreshPluginBusLayouts} variant="device"
              onPreviewGain={previewSendGain} onCommitGain={commitSendGain} onCancelGain={cancelSendGain}
              onTogglePreFader={toggleSendPreFader} onToggleEnabled={toggleSendEnabled}
              onRemoveSend={removeSendRoute} onAddSend={addSendRoute} onUpdateSendRoute={updateSendRoute}
              onCreateBusSend={createBusSend} disabled={ui.busy}
            /> : undefined}
          /></div>
        )}

          {browserTab === "loops" && (
            <LoopLibrary
              entries={loopEntries}
              projectBpm={ui.project.tempo_bpm}
              projectKey={keyAt(ui.project.harmony, 0)}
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
                    ? loopSearch.index?.indexing ? undefined : t("browser.semanticUnavailable")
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
              refreshIndexBusy={loopIndexRefreshBusy}
              query={browserQuery}
              playingPreview={playingPreview}
              onPreview={togglePreview}
            />
          )}
        </div>
      </aside>

      <PanelSplitter orientation="vertical" label={t("browser.title")} value={browserWidth} min={150} max={400}
        className="resizer-left" hidden={!showLeftResizer} onKeyDown={handleLeftKeyDown}
        onResize={value => { const width = calculateBrowserWidth(value, contextDockVisible ? displayedContextWidth : 0, windowWidth - (contextDockVisible ? 16 : 8)); setBrowserWidth(width); localStorage.setItem("float-browser-width", String(width)); }} />

      <section className="editor-pane">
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
                  onImportFile={() => void chooseAndImportFiles()}
                  onRecord={() => void startRecordingFromEmpty()}
                  onAskAI={() => revealContextPanel("partner")}
                />
              )}
            <div className={`arrangement-grid${tempoMapOpen ? " has-tempo-lane" : ""}${chordLaneOpen ? " has-chord-lane" : ""}`} style={{ position: "relative" }}>
              <div className="track-headers">
                <div className="track-header-ruler">{tempoMapOpen && <span className="track-tempo-label">{t("tempomap.title")}<small>BPM</small></span>}{chordLaneOpen && <span className="track-chord-label">{t("chords.trackName")}</span>}<div className="track-ruler-controls"><span className="track-ruler-title">{t("arrangement.tracksHeader")}</span><TimelineLaneToggles tempoOpen={tempoMapOpen} chordOpen={chordLaneOpen} onToggleTempo={() => setTempoMapOpen(open => !open)} onToggleChord={() => setChordLaneOpen(open => !open)} /></div></div>
                {arrangementTracks.map((track) => <TrackHeader key={track.track_id} track={track} index={tracks.findIndex(item => item.track_id === track.track_id)} selected={selectedTrackIds.has(track.track_id)} active={selectedTrackId === track.track_id} busy={ui.busy} onDuplicate={includeClips => void duplicateTracks(track.track_id, includeClips)} gain={pendingMix[track.track_id]?.gain ?? track.gain_db} pan={pendingMix[track.track_id]?.pan ?? track.pan}
                  isLast={tracks.findIndex(item => item.track_id === track.track_id) === tracks.length - 1}
                  groupMember={trackGroups.some(group => group.members.includes(track.track_id))}
                  groupCollapsed={trackGroups.find(group => group.bus === track.track_id)?.collapsed}
                  onToggleGroup={trackGroups.some(group => group.bus === track.track_id) ? () => {
                    const group = trackGroups.find(item => item.bus === track.track_id)!;
                    void applyBatch({ label: t(group.collapsed ? "trackGroup.expand" : "trackGroup.collapse"), commands: [{ kind: "set_track_group_collapsed", payload: { bus: group.bus, collapsed: !group.collapsed } }] }, "ui", undefined, ui.project?.revision);
                  } : undefined}
                  onCreateGroup={canCreateTrackGroup(tracks, trackGroups, selectedTrackIds, track.track_id) ? () => void applyBatch({ label: t("trackGroup.create"), commands: [{ kind: "create_track_group", payload: { bus: crypto.randomUUID(), name: t("trackGroup.defaultName"), members: tracks.filter(item => selectedTrackIds.has(item.track_id)).map(item => item.track_id) } }] }, "ui", undefined, ui.project?.revision) : undefined}
                  onUngroup={trackGroups.some(group => group.bus === track.track_id) ? () => void applyBatch({ label: t("trackGroup.ungroup"), commands: [{ kind: "ungroup_tracks", payload: { bus: track.track_id } }] }, "ui", undefined, ui.project?.revision) : undefined}
                  armed={ui.project?.recording.armed_track === track.track_id}
                  inputSource={ui.project?.recording.armed_track === track.track_id ? ui.project.recording.input_source : null}
                  inputDevices={inputDevices}
                  onArm={() => void armTrack(track)}
                  onInputSource={source => void armTrack(track, source)}
                  onSelect={event => selectTrackOnSurface(track.track_id, event, arrangementTracks)}
                  onSelectAll={() => {
                    trackSelection.selectAll(arrangementTracks, track.track_id);
                    setSelectedClipIds(new Set());
                    setLastSelectedClipId(null);
                  }}
                  onMixChange={(type, value) => previewMix(track, type, value)}
                  onCommit={(type, value) => commitMix(track, type, value)}
                  onCancel={type => cancelMix(track, type)}
                  onToggle={type => toggleTracks(track, type)}
                  onRename={name => renameTrack(track, name)}
                  onDelete={() => {
                    void applyBatch({ label: t("cmd.deleteTrackNamed", { track: track.name }), commands: [{ kind: "delete_track", payload: { track: track.track_id } }] }, "ui", "command.delete_track", ui.project?.revision)
                      .then(applied => { if (applied) showUndoNotice(t("notice.trackDeleted", { name: track.name })); });
                  }}
                  onReorder={(sourceTrackId, toIndex) => {
                    const sourceTrack = ui.project?.tracks.find(candidate => candidate.track_id === sourceTrackId);
                    if (!sourceTrack) return;
                    void applyBatch({ label: t("cmd.reorderTrackNamed", { track: sourceTrack.name }), commands: [{ kind: "reorder_track", payload: { track: sourceTrackId, to_index: toIndex } }] });
                  }}
                  customColor={resolveTrackColor(track.track_id, trackColors)}
                  onColorChange={color => handleTrackColorChange(track.track_id, color)}
                  automationLaneHeights={automationLaneHeights}
                  onResizeAutomationLane={resizeAutomationLane}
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
                    }, "ui", undefined, ui.project?.revision);
                  }}
                />)}
                <div className="add-track-row"><button data-testid="add-track" aria-haspopup="dialog" onClick={() => setShowAddTrack(true)}><Icon name="plus" />{t("track.addNew")}</button>
                </div>
              </div>
              <Timeline
              trackColors={trackColors}
              renderTempoLane={tempoMapOpen ? viewport => <TempoLane {...viewport} height={110} axisWidth={0} showHeader={false}
                changes={ui.project?.tempo_changes ?? []}
                meterSegments={ui.project?.meter_segments ?? []} t={t} busy={ui.busy}
                onAdd={(beat, bpm) => applyBatch({ label: t("cmd.addTempoBpm", { bpm }),
                  commands: [{ kind: "add_tempo_change", payload: { id: crypto.randomUUID(), position: Math.round(beat * 960_000), bpm } }] })}
                onUpdate={(id, beat, bpm) => applyBatch({ label: t("cmd.setTempoBpm", { bpm }),
                  commands: [
                    { kind: "set_tempo_change_bpm", payload: { id, bpm } },
                    { kind: "move_tempo_change", payload: { id, position: Math.round(beat * 960_000) } },
                  ] })}
                onSetBpm={(id, bpm) => applyBatch({ label: t("cmd.setTempoBpm", { bpm }),
                  commands: [{ kind: "set_tempo_change_bpm", payload: { id, bpm } }] })}
                onMove={(id, beat) => applyBatch({ label: t("cmd.moveTempoChange"),
                  commands: [{ kind: "move_tempo_change", payload: { id, position: Math.round(beat * 960_000) } }] })}
                onDelete={id => applyBatch({ label: t("cmd.deleteTempoChange"),
                  commands: [{ kind: "delete_tempo_change", payload: { id } }] }, "ui", undefined, ui.project?.revision).then(() => {})} /> : undefined}
              renderChordLane={chordLaneOpen ? viewport => renderChordLane(viewport) : undefined}
              ref={timelineRef}
              tracks={arrangementTracks}
              recording={audioRecording ? ui.project.recording : undefined}
              projectTracks={tracks}
              trackGroups={ui.project.track_groups}
              loopSections={sections}
              markers={ui.project.markers || []}
              sampleRate={ui.project.sample_rate}
              tempoBpm={ui.project.tempo_bpm}
              tempoChanges={ui.project.tempo_changes}
              meterSegments={ui.project.meter_segments}
              revision={ui.project.revision}
              magicCommit={partnerMagic}
              expandedTrackIds={expandedTrackIds}
              automationLaneHeights={automationLaneHeights}
              parameterMetadata={parameterMetadata}
              onDroppedFiles={handleDroppedFiles}
              onDroppedLoop={(paths, trackId, sample, options) =>
                // Bind the stretch to the project it was measured against.
                importFiles(paths, trackId, sample, { ...options, baseRevision: ui.project?.revision })}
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
                const hasDelete = batch.commands.some((c) => c.kind === "delete_clip");
                if (hasDelete) {
                  const source = pendingTimelineSource.current;
                  pendingTimelineSource.current = "ui";
                  const count = batch.commands.filter((c) => c.kind === "delete_clip").length;
                  void applyBatch(batch, source, "command.delete_clip", ui.project?.revision)
                    .then(applied => { if (applied && count === batch.commands.length) showUndoNotice(t("notice.clipsDeleted", { count })); });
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
          min={DOCK_MIN_HEIGHT} max={Math.max(DOCK_MIN_HEIGHT, windowHeight - 200)} className="resizer-bottom" hidden={!detailVisible}
          onKeyDown={handleBottomKeyDown}
          onResize={value => { const height = clampDockHeight(value, document.querySelector(".editor-pane")?.getBoundingClientRect().height ?? windowHeight); setBottomHeight(height); localStorage.setItem("float-bottom-height", String(height)); }}
          onDoubleClick={() => {
            // Toggle between a compact dock and a tall editing dock.
            const editorHeight = document.querySelector(".editor-pane")?.getBoundingClientRect().height ?? windowHeight;
            const tall = clampDockHeight(Math.round(editorHeight * 0.72), editorHeight);
            const next = bottomHeight >= tall - 8 ? clampDockHeight(PIANO_ROLL_MIN_DOCK_HEIGHT, editorHeight) : tall;
            setBottomHeight(next);
            localStorage.setItem("float-bottom-height", String(next));
          }}
          title={t("layout.resizerHint")} />

        {availableBottomTabs.length > 0 && <section className="bottom-dock" hidden={!detailVisible} style={{ flex: `0 1 ${bottomHeight}px`, height: `${bottomHeight}px` }}>
          <div className="dock-header">
            <PanelTabs<BottomTab> className="deck-tabs" label={t("layout.editorDetailPanels")} idPrefix="bottom"
              active={bottomOpen ? activeBottomTab : null} onSelect={openBottomTab} controls="bottom-editor-content"
              tabs={availableBottomTabs.map(id => ({ id, label: { mixer: t("tabs.mixer"), device: t("tabs.device"), piano: t("tabs.piano") }[id] }))} />
          </div>
          <div id="bottom-editor-content" className="dock-content" hidden={!bottomOpen}>
          {activeBottomTab === "mixer" && <div className="mixer-strips strip-bank">
            {mixerTracks.map(track => renderStrip(track, "mixer"))}
          </div>}
          {activeBottomTab === "piano" && (pianoClip?.clip.content.type === "midi" ? (
            <PianoRoll
              clip={pianoClip.clip}
              regions={pianoRegions}
              pitchBendRange={pianoClip.track.pitch_bend_range ?? 2}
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
              auditionInstanceId={pianoClip.track.effects.find((effect) => effect.enabled && isInstrumentEffect(effect, pluginNames))?.id ?? null}
              harmony={harmony}
              onAudition={(note, velocity = 96, clipId) => {
                const owner = tracks.find(track => track.clips.some(clip => clip.clip_id === clipId)) ?? pianoClip.track;
                const instanceId = owner.effects.find((effect) => effect.enabled && isInstrumentEffect(effect, pluginNames))?.id;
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
              { id: "partner", label: t("context.tabPartner") },
              { id: "history", label: t("context.tabHistory") }, { id: "analysis", label: t("context.tabAnalysis") },
            ]} />
        </div>
{contextTab === "analysis" && <AnalysisPanel store={analysisStore}
          revision={ui.project?.revision ?? 0}
          history={ui.project.history}
          onLocate={!isCaptureActive && !ui.project?.recording.recording ? (start, end) => {
            timelineRef.current?.focusRange(start, end);
            void invoke("transport_control", { action: { action: "seek", sample: start } })
              .catch(error => dispatch({ type: "error", error: errorMessage(error) }));
          } : undefined}
          onPlaySection={!ui.busy && canMoveSection ? section => sectionNavigation.select(section, true) : undefined}
          section={sections.find(section => section.id === visibleSectionId)}
          sections={sections}
          loop={playbackLoop}
        />}

        <section hidden={contextTab !== "partner"} id="context-panel-partner" className="partner-panel partner-panel-acp" role="tabpanel">
          <div className="section-heading aiP-header">
            <strong>{partnerTitle}</strong>
            <button type="button" className="icon-button secondary" aria-label={t("aiP.newChat")} title={t("aiP.newChat")} disabled={aiGenerating || externalBusy || choosingPartner} onClick={newPartnerConversation}><Icon name="draw" size={14} /></button>
            <details className="acp-account-menu" onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) event.currentTarget.open = false; }}>
              <summary aria-label={t("partner.settings")} title={t("partner.settings")}><Icon name="more" /></summary>
              <div className="acp-account-popover"><button type="button" aria-pressed={partnerMagicSoundEnabled} onClick={() => setPartnerMagicSoundEnabled(!partnerMagicSoundEnabled)}>{t("partner.magicSound")}{partnerMagicSoundEnabled ? " ✓" : ""}</button></div>
            </details>
          </div>
          {showPartnerChooser && appSettings && <><PartnerServiceChooser ai={appSettings.ai} connectionRevision={providerConnectionRevision} agents={connectedAgents} disabled={settingsBusy || externalBusy || aiGenerating}
            choose={service => void choosePartnerService(service)} chooseAgent={agent => choosePartnerAgent(agent, true)} setup={openPartnerSettings} />
            {aiError && <small role="alert" className="aiP-feedback">{aiError}</small>}</>}
          {ACP_AGENTS.map(agent => <ExternalPartnerPanel key={agent} agent={agent} active={!showPartnerChooser && partnerBackend === agent} onBusy={setExternalBusy}
            onConnectionChange={reportAgentConnection} newSessionRequest={newAgentSession[agent] ?? 0} onNewConversation={newPartnerConversation} />)}
          {partnerBackend === "builtin" && (!showPartnerChooser || (!choosingPartner && (orphanPendingDrafts.length > 0 || inactiveDrafts.length > 0))) && <>
          <div className="partner-content-scroll">
            <>
              <div className="chat-messages-list" hidden={!appSettings?.ai?.provider && chatMessages.length === 0 && !aiGenerating && !aiError && orphanPendingDrafts.length === 0 && inactiveDrafts.length === 0} ref={attachChatViewport} tabIndex={0} onScroll={(event) => {
                const node = event.currentTarget;
                chatScrollRef.current = { top: node.scrollTop, follow: node.scrollHeight - node.clientHeight - node.scrollTop < 24 };
              }}>
              {chatMessages.length > 0 && (
                <>
                  {chatMessages.map((msg) => (
                    <PartnerMessageFrame
                      as="article"
                      key={msg.id}
                      className={`acp-message acp-message-${msg.role === "user" ? "user" : "text"} chat-message role-${msg.role}`}
                      role={msg.role}
                      messageId={msg.id}
                    >
                      {msg.role === "user" ? (
                        <>
                          <div>
                            {msg.content && <div className="chat-message-text"><MarkdownMessage>{msg.content}</MarkdownMessage></div>}
                          </div>
                          <span className="acp-avatar" aria-hidden="true"><Icon name="user" size={16} /></span>
                        </>
                      ) : (
                        <>
                          <span className="acp-avatar" aria-label={t("partner.rolePartner")}><Icon name="audio" size={18} /></span>
                          <div>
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
                                {!msg.streaming && msg.plan?.length ? <LivePartnerPlan plan={msg.plan} t={t} /> : null}
                                <PartnerResponse activity={msg.activity} text={msg.content} streaming={msg.streaming} />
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
                              return run ? <PartnerRunSummary run={run} history={ui.project?.history ?? []} onUndo={!ui.busy && !aiGenerating && !externalBusy && ui.project?.can_undo ? undoPartnerChanges : undefined} /> : null;
                            })()}
                            {(() => {
                              const candidate = preferenceCandidate(msg.planArtifacts);
                              return candidate ? <PreferenceCandidateCard key={candidate.id} candidate={candidate} /> : null;
                            })()}
                          </div>
                        </>
                      )}
                    </PartnerMessageFrame>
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
                  <span className="ai-error-text"><strong>{t("partner.errorPrefix")}</strong> {aiError.includes("subscription_sharing_usage_limit_exceeded") ? t("chatgptPlan.limit") : aiError}</span>
                  {aiError.includes("subscription_sharing_usage_limit_exceeded") && <button type="button" onClick={() => void manageChatgptUsage().catch(() => setAiError(t("chatgptPlan.error")))}>{t("chatgptPlan.manage")}</button>}
                  <button className="secondary icon-button ai-retry-button" aria-label={t("partner.btnRetry")} title={t("partner.btnRetry")} onClick={() => void submitAiPrompt(lastPrompt, true)}><Icon name="refresh" /></button>
                </div>
              )}

              </div>


            </>

          {/* Proposals live inside the conversation that produced them; only proposals without an
              originating message (external MCP agents, previous sessions) are listed here. */}
          </div>
              {!showPartnerChooser && <PartnerComposer
                className="acp-composer ai-chat-composer"
                fieldClassName="acp-composer-field ai-prompt-field"
                label={t("aiDock.label")}
                value={aiPrompt}
                placeholder={t("aiDock.label")}
                autoResize
                canEnter={!aiGenerating && !settingsBusy && Boolean(appSettings?.ai?.model)}
                textareaRef={element => { aiPromptRef.current = element; }}
                onChange={setAiPrompt}
                onSubmit={() => void submitAiPrompt()}
              >
                <div className="acp-composer-toolbar">
                  <PartnerModelPicker ai={appSettings?.ai} disabled={aiGenerating || settingsBusy || !appSettings}
                    onSave={savePartnerModel} onNew={newPartnerConversation} onUsage={() => void manageChatgptUsage().catch(() => setAiError(t("chatgptPlan.error")))} />
                  {aiGenerating ? (
                    <button
                      className="acp-send ai-send-button"
                      type="button"
                      aria-label={t("partner.stop")}
                      title={t("partner.stop")}
                      onClick={cancelActiveAiRequest}
                    >
                      <Icon name="stop" />
                    </button>
                  ) : (
                    <button
                      className="acp-send ai-send-button"
                      type="submit"
                      aria-label={t("partner.send")}
                      title={t("partner.send")}
                      disabled={ui.busy || settingsBusy || aiGenerating || !aiPrompt.trim() || !appSettings?.ai?.provider || !appSettings.ai.model}
                    >
                      <Icon name="send" />
                    </button>
                  )}
                </div>
                <span className="sr-only" role="status" aria-live="polite">{aiAnnouncement}</span>
              </PartnerComposer>}
          </>}
        </section>

        {contextTab === "history" && <HistoryList key={ui.project.project_path} project={ui.project} busy={ui.busy}
          effectName={plugin_id => getEffectDisplayName({ plugin_id }, pluginNames, t)}
          onUndo={plan => moveHistory("undo", plan)} onRedo={plan => moveHistory("redo", plan)} />}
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
              void run(() => invokeHistoryMove("undo"));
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
        {backend?.state !== "running" && <button type="button" className="audio-backend-status" title={backend?.detail || t("settings.tabAudio")} onClick={() => void openSettings()}>
          {t(backend?.state === "transport_only" ? "statusbar.audioUnavailable" : "statusbar.audioStarting")}
        </button>}
        <AudioStatusReadout backend={backend} projectRate={ui.project.sample_rate} />
        <DspLoadStatus key={ui.project.project_path} backend={backend} playing={isPlaying} onBufferSettings={() => void openSettings("audio")} />
        <div className="status-save"><span role="status" title={saveStatusHelp} className={savePending ? "status-save-pending" : undefined}>{saveLabel}</span>{!isSaving && !isCaptureActive && !savePending && lastSave?.path === ui.project.project_path && <time dateTime={new Date(lastSave.time).toISOString()}>{historyClock(lastSave.time)}</time>}</div>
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
        </div><span data-testid="statusbar-tracks" data-track-count={tracks.length} data-revision={ui.project.revision}>{t("statusbar.tracksCount", { count: tracks.length })}</span>{Boolean(ui.project.media_issues?.length) && <span>{t("statusbar.warningsCount", { count: ui.project.media_issues.length })}</span>}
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
        <button className="status-commands" aria-keyshortcuts="Meta+K Control+K" onClick={() => { paletteZoomFocus.current = document.activeElement; setPaletteOpen(true); }}>{t("statusbar.btnCommands")}<span className="status-command-hint" aria-hidden="true" data-shortcut={navigator.platform.startsWith("Mac") ? "⌘K" : "Ctrl+K"} /></button>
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
      {showMidiExportDialog && <MidiExportDialog key={ui.project.project_id ?? ui.project.project_path} tracks={tracks} trackColors={trackColors} onClose={() => setShowMidiExportDialog(false)} />}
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
                    readOnly
                    placeholder={t("fbSettings.notChosen")}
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
                }}>{EXPORT_FORMATS.map(format => <option key={format} value={format}>{EXPORT_FORMAT_LABELS[format]}</option>)}</select>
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
                  disabled={isExporting || exportFileFormat === "mp3"}
                >
                  <option value={16}>{t("export.bit16")}</option>
                  <option value={24}>{t("export.bit24")}</option>
                  <option value={32} disabled={!supportsFloatBitDepth(exportFileFormat)}>{t("export.bit32")}</option>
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
                  value={Number.isNaN(exportConfig.tail_seconds) ? "" : exportConfig.tail_seconds}
                  onChange={(e) => setExportConfig({ ...exportConfig, tail_seconds: e.target.valueAsNumber })}
                  disabled={isExporting}
                />
              </div>

            </div>
            <div className="export-feedback-slot">
            {exportPreflightIssues.length > 0 && (
              <ul id="export-preflight" className="export-error" role="status">
                {exportPreflightIssues.map(issue => <li key={issue}>{t(issue)}</li>)}
              </ul>
            )}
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

            {exportProgress?.done && !exportProgress.error && (exportProgress.readiness_notes?.length ?? 0) > 0 && <details className="export-readiness-notes">
              <summary>{t("export.readinessDetails")}</summary>
              <p>{t("export.readinessExplanation")}</p>
            </details>}
            </div>
            <div className="export-actions">
              {isExporting && (
                <button className="btn-cancel" onClick={() => void invoke("cancel_export")}>
                  {t("export.cancel")}
                </button>
              )}
              <button
                className="btn-confirm"
                disabled={isExporting || exportPreflightIssues.length > 0}
                aria-describedby={exportPreflightIssues.length > 0 ? "export-preflight" : undefined}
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
          initialTab={settingsInitialTab}
          initialAiProvider={settingsAiProvider}
          settings={appSettings}
          connectedAgents={connectedAgents}
          onChangePartnerBackend={backend => {
            if (backend !== "builtin") { setShowSettings(false); choosePartnerAgent(backend, false); }
          }}
          onAddLoopFolder={() => void addLoopFolder()}
          onRemoveLoopFolder={folder => void removeLoopFolder(folder)}
          loopIndexStatus={loopIndexStatus}
          onPollLoopIndex={pollLoopIndexStatus}
          onReanalyzeLoops={reanalyzeLoops}
          onRescanLoops={rescanLoops}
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
          onChangeAi={async (ai) => {
            const latest = appSettingsRef.current;
            if (!latest || !ai) return false;
            const active = ai.provider;
            const removed = active && typeof active === "object" && !ai.connections?.some(connection => sameProvider(connection.provider, active));
            if (removed && (aiRequestGateRef.current.hasActive() || savingPartnerModel.current)) return false;
            const next = removed ? { ...ai, provider: null, model: null, endpoint: null } : ai;
            const saved = await persistSettings({ ...latest, ai: next }, false, true);
            if (saved && removed && partnerBackend === "builtin") resetPartnerDraft();
            return saved;
          }}
          onProviderConnectionChange={refreshProviderConnections}
          onClose={() => { setShowSettings(false); refreshProviderConnections(); }}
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
      {tempoPrompt && (
        <ImportTempoDialog
          choices={tempoPrompt.choices}
          projectBpm={ui.project && ui.project.tempo_changes.length <= 1 ? ui.project.tempo_bpm : null}
          onDecide={(decision) => {
            setTempoPrompt(null);
            tempoPrompt.resolve(decision);
          }}
        />
      )}
    </main>
  );
}
