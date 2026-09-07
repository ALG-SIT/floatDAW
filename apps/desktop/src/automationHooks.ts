import type { BackendStatus, DesktopState, TransportView } from "./types";
import type { UiHealthSnapshot } from "./uiHealth";
import type {
  FloatAutomationApi,
  UiActionElement,
  UiClipRect,
  UiClipSnapshot,
  UiOpenPanelsSnapshot,
  UiSelectionSnapshot,
  UiSnapshot,
  UiTimelineViewport,
  UiTrackSnapshot,
  UiTransportSnapshot,
} from "./automationTypes";
import { isRemoteBackendEnabled } from "./remoteBackend";
import { testHooksEnabled } from "./testHooks";
import {
  TICKS_PER_QUARTER,
  clipLengthSamples,
  clipStartSample,
  formatMusicalTick,
  type Viewport,
} from "./renderer";

export interface AutomationStateSource {
  project: DesktopState | null;
  transport: TransportView | null;
  selectedTrackId?: string | null;
  backend?: BackendStatus;
  selectedClipIds: Set<string>;
  lastSelectedClipId: string | null;
  showProjectStart: boolean;
  showSettings: boolean;
  showShortcutsHelp: boolean;
  paletteOpen: boolean;
  browserOpen: boolean;
  contextTab: string;
  layoutProfile: string;
  settingsNotice: string | null;
  settingsError: string | null;
  aiError: string | null;
}

let stateGetter: (() => AutomationStateSource) | null = null;
let customNextFilePath: string | undefined = undefined;

export function registerAutomationSource(getter: () => AutomationStateSource): void {
  stateGetter = getter;
}

function getClipRect(clipId: string): UiClipRect | undefined {
  if (typeof document === "undefined") return undefined;
  const el =
    document.querySelector(`[data-clip-id="${clipId}"]`) ||
    document.querySelector(`[data-testid="clip-${clipId}"]`);
  if (!el) return undefined;
  const rect = el.getBoundingClientRect();
  return {
    x: rect.x,
    y: rect.y,
    width: rect.width,
    height: rect.height,
  };
}

function getTimelineViewport(): UiTimelineViewport {
  if (typeof document === "undefined") {
    return { zoom: 1, scrollLeft: 0, scrollTop: 0, viewportWidth: 0, viewportHeight: 0 };
  }
  const el =
    document.querySelector(".timeline-body") ||
    document.querySelector(".timeline-viewport") ||
    document.querySelector(".timeline-container") ||
    document.querySelector(".timeline-content") ||
    document.querySelector(".timeline-panel");
  if (!el) {
    return { zoom: 1, scrollLeft: 0, scrollTop: 0, viewportWidth: 0, viewportHeight: 0 };
  }
  return {
    zoom: 1,
    scrollLeft: el.scrollLeft,
    scrollTop: el.scrollTop,
    viewportWidth: el.clientWidth,
    viewportHeight: el.clientHeight,
  };
}

function getUiHealthSnapshot(): UiHealthSnapshot | null {
  if (typeof window === "undefined") return null;
  const healthApi = (
    window as Window & { __FLOAT_UI_HEALTH__?: { snapshot: () => UiHealthSnapshot } }
  ).__FLOAT_UI_HEALTH__;
  return healthApi ? healthApi.snapshot() : null;
}

export function createUiSnapshot(source?: AutomationStateSource | null): UiSnapshot {
  const src = source !== undefined ? source : stateGetter ? stateGetter() : null;
  const project = src?.project ?? null;
  const transport = src?.transport ?? project?.transport ?? null;

  const sampleRate = project?.sample_rate ?? 48000;
  const tempoBpm = project?.tempo_bpm ?? 120;

  let musicalFormatted = "1:1.000";
  let positionSample = 0;
  let playing = false;
  let loopEnabled = false;
  let loopStart = 0;
  let loopEnd = 0;

  if (transport) {
    playing = transport.playing;
    positionSample = transport.position_sample;
    loopEnabled = transport.loop_enabled;
    loopStart = transport.loop_start;
    loopEnd = transport.loop_end;
    if (transport.musical) {
      musicalFormatted = `${transport.musical.bar}:${transport.musical.beat}.${formatMusicalTick(transport.musical.tick)}`;
    }
  }

  const transportSnapshot: UiTransportSnapshot = {
    playing,
    positionSample,
    musicalFormatted,
    loopEnabled,
    loopStart,
    loopEnd,
  };

  const selectedClipIds = src?.selectedClipIds ? Array.from(src.selectedClipIds) : [];
  const selectedClipIdSet = new Set(selectedClipIds);

  // Tempo-map-aware conversion viewport. Reusing the renderer helpers keeps the
  // snapshot on the same piecewise tempo map the timeline draws with, instead of
  // re-deriving a constant-tempo formula here.
  const timebase: Viewport = {
    startSample: 0,
    endSample: 1,
    widthPx: 1,
    heightPx: 1,
    trackCount: project?.tracks.length ?? 0,
    laneHeightPx: 1,
    sampleRate,
    tempoBpm,
    tempoChanges: project?.tempo_changes,
    dpr: 1,
  };

  const tracks: UiTrackSnapshot[] = (project?.tracks ?? []).map((t) => {
    const clips: UiClipSnapshot[] = t.clips.map((c) => {
      const clipStart = clipStartSample(c, timebase);
      const clipLen = clipLengthSamples(c, timebase);

      // The timeline labels every region with its track name, so the snapshot
      // reports that same string: `floatui snapshot` is compared against what is
      // actually rendered. Media and note identity stay available as separate
      // fields instead of being encoded into the label.
      return {
        id: c.clip_id,
        name: t.name,
        startSample: clipStart,
        lengthSample: clipLen,
        selected: selectedClipIdSet.has(c.clip_id),
        rect: getClipRect(c.clip_id),
        ...(c.content.type === "audio" ? { mediaId: c.content.value.media_id } : {}),
        ...(c.content.type === "midi" ? { noteCount: c.content.value.notes.length } : {}),
      };
    });

    const isArmed = project?.recording.armed_track === t.track_id;

    return {
      id: t.track_id,
      name: t.name,
      kind: t.kind,
      gainDb: t.gain_db,
      pan: t.pan,
      mute: t.mute,
      solo: t.solo,
      armed: isArmed,
      selected: t.track_id === src?.selectedTrackId,
      clips,
    };
  });

  const selection: UiSelectionSnapshot = {
    selectedClipIds,
    lastSelectedClipId: src?.lastSelectedClipId ?? null,
    selectedTrackId: src?.selectedTrackId ?? null,
  };

  const openPanels: UiOpenPanelsSnapshot = {
    showProjectStart: src?.showProjectStart ?? false,
    showSettings: src?.showSettings ?? false,
    showShortcutsHelp: src?.showShortcutsHelp ?? false,
    paletteOpen: src?.paletteOpen ?? false,
    browserOpen: src?.browserOpen ?? true,
    contextTab: src?.contextTab ?? "inspector",
    layoutProfile: src?.layoutProfile ?? "compose",
  };

  const notices: string[] = [];
  if (project?.load_notice) notices.push(project.load_notice);
  if (src?.settingsNotice) notices.push(src.settingsNotice);
  if (src?.settingsError) notices.push(src.settingsError);
  if (src?.aiError) notices.push(src.aiError);
  if (project?.media_issues && project.media_issues.length > 0) {
    notices.push(`${project.media_issues.length} media issues`);
  }

  notices.push(...(src?.backend ?? project?.backend)?.events ?? []);

  const uiHealth = getUiHealthSnapshot();
  const errors: string[] = [];
  if (uiHealth) {
    for (const err of uiHealth.unhandledErrors) {
      errors.push(err.message);
    }
  }

  return {
    revision: project?.revision ?? 0,
    projectPath: project?.project_path ?? null,
    sampleRate,
    tempoBpm,
    transport: transportSnapshot,
    tracks,
    selection,
    openPanels,
    notices,
    timelineViewport: getTimelineViewport(),
    uiHealth,
    errors,
  };
}

export function collectUiActions(): UiActionElement[] {
  if (typeof document === "undefined") return [];

  const elements = document.querySelectorAll<HTMLElement>(
    "[data-testid], button, [role='button'], input[type='button'], input[type='submit']",
  );

  const actions: UiActionElement[] = [];
  const seen = new Set<string>();

  elements.forEach((el) => {
    const testId = el.getAttribute("data-testid") || undefined;
    const ariaLabel = el.getAttribute("aria-label");
    const title = el.getAttribute("title");
    const text = el.innerText?.trim();
    const placeholder = (el as HTMLInputElement).placeholder;
    const value = (el as HTMLInputElement).value;

    const label = ariaLabel || title || text || placeholder || value || testId || "";
    const kind =
      el.tagName.toLowerCase() === "button"
        ? "button"
        : (el.getAttribute("role") || el.tagName.toLowerCase());

    const disabled =
      (el as HTMLButtonElement).disabled === true ||
      el.getAttribute("aria-disabled") === "true" ||
      el.hasAttribute("disabled");

    const rect = el.getBoundingClientRect();
    const style = typeof window !== "undefined" ? window.getComputedStyle(el) : null;
    const visible =
      rect.width > 0 &&
      rect.height > 0 &&
      style?.display !== "none" &&
      style?.visibility !== "hidden" &&
      style?.opacity !== "0";

    const key = `${testId ?? ""}:${label}:${kind}:${el.className}`;
    if (!seen.has(key)) {
      seen.add(key);
      actions.push({
        testId,
        label,
        kind,
        disabled,
        visible,
      });
    }
  });

  return actions;
}

export function installAutomationHooks(force = false): boolean {
  if (typeof window === "undefined") return false;

  const isDevOrTest = (() => {
    try {
      return Boolean(
        import.meta.env?.DEV ||
        import.meta.env?.VITE_FLOAT_TEST_HOOKS === "1" ||
        import.meta.env?.VITE_FLOAT_REMOTE_BACKEND
      );
    } catch {
      return false;
    }
  })();

  const shouldInstall = force || testHooksEnabled() || isRemoteBackendEnabled() || isDevOrTest;
  if (!shouldInstall) return false;

  const api: FloatAutomationApi = {
    snapshot: () => createUiSnapshot(),
    actions: () => collectUiActions(),
    get nextFilePath() {
      return customNextFilePath;
    },
    set nextFilePath(path: string | undefined) {
      customNextFilePath = path;
    },
  };

  window.__FLOAT_AUTOMATION__ = api;
  return true;
}
