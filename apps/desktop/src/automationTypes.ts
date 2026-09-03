import type { UiHealthSnapshot } from "./uiHealth";

export interface UiClipRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface UiClipSnapshot {
  id: string;
  /** Label as rendered on the timeline region (the track name). */
  name: string;
  startSample: number;
  lengthSample: number;
  selected: boolean;
  rect?: UiClipRect;
  /** Pool asset backing an audio clip. */
  mediaId?: string;
  /** Note count of a MIDI clip. */
  noteCount?: number;
}

export interface UiTrackSnapshot {
  id: string;
  name: string;
  kind: string;
  gainDb: number;
  pan: number;
  mute: boolean;
  solo: boolean;
  armed: boolean;
  selected: boolean;
  clips: UiClipSnapshot[];
}

export interface UiTransportSnapshot {
  playing: boolean;
  positionSample: number;
  musicalFormatted: string;
  loopEnabled: boolean;
  loopStart: number;
  loopEnd: number;
}

export interface UiSelectionSnapshot {
  selectedClipIds: string[];
  lastSelectedClipId: string | null;
  selectedTrackId: string | null;
}

export interface UiOpenPanelsSnapshot {
  showProjectStart: boolean;
  showSettings: boolean;
  showShortcutsHelp: boolean;
  paletteOpen: boolean;
  browserOpen: boolean;
  contextTab: "partner" | "inspector" | "history" | "analysis" | string;
  layoutProfile: "compose" | "mix" | "partner" | string;
}

export interface UiTimelineViewport {
  zoom: number;
  scrollLeft: number;
  scrollTop: number;
  viewportWidth: number;
  viewportHeight: number;
}

export interface UiSnapshot {
  revision: number;
  projectPath: string | null;
  sampleRate: number;
  tempoBpm: number;
  transport: UiTransportSnapshot;
  tracks: UiTrackSnapshot[];
  selection: UiSelectionSnapshot;
  openPanels: UiOpenPanelsSnapshot;
  notices: string[];
  timelineViewport: UiTimelineViewport;
  uiHealth: UiHealthSnapshot | null;
  errors: string[];
}

export interface UiActionElement {
  testId?: string;
  label: string;
  kind: string;
  disabled: boolean;
  visible: boolean;
  selector?: string;
}

export interface FloatAutomationApi {
  snapshot(): UiSnapshot;
  actions(): UiActionElement[];
  nextFilePath?: string;
}
