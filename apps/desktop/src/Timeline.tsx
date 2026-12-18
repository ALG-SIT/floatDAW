import { shortcutHint } from "./components/ShortcutsDialog";
import { DEFAULT_AUTOMATION_LANE_HEIGHT } from "./automationLaneHeight";
import { readEditorPreferences, writeFollowPlayhead, subscribeEditorPreferences } from "./editorPreferences";
import { quantizeRegionCommands, readQuantizePreferences } from "./quantizePreferences";
import { Icon } from "./components/Icon";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { RealtimeParamPreview } from "./realtimeParamPreview";
import { RecordingWaveform } from "./components/RecordingWaveform";
import { FileDropPreview } from "./components/FileDropPreview";
import { ClipStretchBadge } from "./components/LoopTempoMatch";
import { useLoopDrop, LoopDropPreview } from "./components/LoopDropPreview";
import type { SongSection } from "./songMap";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, forwardRef, useImperativeHandle } from "react";
import type { CSSProperties, ReactNode } from "react";
import {
  compatibleTrack,
  locateClips,
  pasteStartSamples,
  placementAt,
  projectEndSample,
  snapIntervalSamples,
  snapSample,
  resolveOverlaps,
  createCrossfadeCommands,
  createMidiJoinCommands,
  type LocatedClip,
  type SnapMode,
} from "./arrangementEditing";
import { TRACK_COLORS, resolveClipColor, resolveTrackColor, type TrackColors } from "./components/trackColors";
import {
  beatTickToSample,
  clipEndSample,
  clipLengthSamples,
  clipStartSample,
  clipStartTick,
  clipToPixels,
  durationFromSamples,
  nearestBarTick,
  sampleToBeatTick,
  xToSample,
  type PeakData,
  type Viewport,
} from "./renderer";
import type { Batch, ClipDetail, TrackDetail, TrackGroup, MarkerDetail, TempoChange, MeterSegment, ParameterMetadata, ClipPlacement, DurationValue, AutomationLane, AutomationPoint } from "./types";
import { CLIP_BODY_INSET_PX, CLIP_TITLE_HEIGHT_PX } from "./renderer";
import { drawTimelineRuler, WebGL2Renderer } from "./WebGL2Renderer";
import { groupPreviewRegions } from "./groupPreview";
import { timelinePalette } from "./timelinePalette";
import { clipBodyColor, clipTitleColors, MUTED_CLIP_SATURATION } from "./clipTitle";
import { loopedPeakQueryPlan, peakQueryPlan } from "./waveform";
import { garbageCollectPeakCache, needsPeakRequest } from "./peakCache";
import { useI18n } from "./i18n";
import { edgeEdit, repeatBoundaries, repeatPreview, type ClipEdge } from "./timelineClipEdge";
import "./timelineClipEdge.css";
import { scheduleRaf } from "./rafLoop";
import { THEME_CHANGE_EVENT } from "./theme";
import { automationTargetDetails } from "./automationTarget";
import { panToPercent } from "./panUnits";
import { useMagicArrival, type MagicCommitSignal } from "./partnerMagic";
import { useCommitHolds } from "./commitHold";
import { automationPoint, clipEdits, loopRegion, markerPosition, overlapPrediction } from "./commitPredictors";
import { onLoop, onMarkers, onTracks, useTimelineHolds } from "./timelineCommitHold";
import { CHORD_LANE_HEIGHT } from "./components/ChordLane";
import { chordDropTrackAt, type ChordDropTrackAt } from "./chordDropTarget";
import { isTextEditingTarget } from "./desktopInteraction";

// Must match TrackHeader's non-automation height so the header and canvas
// remain aligned when the input-device control takes a dedicated row.
const LANE_HEIGHT_PX = 80;

/** Returns a copy of `clip` whose extent expresses `lengthSamples` in the clip's own domain. */
function withExtentSamples(
  clip: ClipDetail,
  lengthSamples: number,
  anchorSample: number,
  vp: Viewport,
): ClipDetail {
  const duration = durationFromSamples(lengthSamples, anchorSample, clip, vp);
  return {
    ...clip,
    extent: duration.type === "musical"
      ? { type: "musical", len: duration.value }
      : { type: "samples", len: duration.value },
  };
}
// Keep the time scale and named markers in separate 24px rows.
const RULER_HEIGHT_PX = 48;
const MARKER_ROW_TOP_PX = 24;
const MIN_TIMELINE_CONTENT_HEIGHT_PX = 360;
const RESIZE_EDGE_PX = 8;
const MIN_SAMPLES_PER_PIXEL = 1;
const MAX_SAMPLES_PER_PIXEL = 48_000 * 60;

export function timelineContentHeight(availableContentHeight: number, tracksHeight: number): number {
  return Math.max(MIN_TIMELINE_CONTENT_HEIGHT_PX, availableContentHeight, tracksHeight);
}

interface Props {
  recording?: import("./types").RecordingStatus;
  trackColors?: TrackColors;
  tracks: TrackDetail[];
  projectTracks?: TrackDetail[];
  trackGroups?: TrackGroup[];
  markers: MarkerDetail[];
  sampleRate: number;
  tempoBpm: number;
  tempoChanges?: TempoChange[];
  meterSegments?: MeterSegment[];
  revision: number;
  magicCommit?: MagicCommitSignal | null;
  playheadSample: number;
  playing: boolean;
  selectedClipIds: ReadonlySet<string>;
  lastSelectedClipId: string | null;
  snapMode: SnapMode;
  onSnapModeChange: (mode: SnapMode) => void;
  onSelectionChange: (ids: Set<string>, lastId: string | null) => void;
  /** Promise を返すと、確定後の表示を反映（または失敗）まで保持する。 */
  onApplyBatch: (batch: Batch) => void | Promise<unknown>;
  onApplyInternalBatch: (batch: Batch) => void | Promise<unknown>;
  /** プロジェクトの識別。変わると確定後の保持を破棄する。 */
  projectScope?: string;
  onConsolidate: (clipIds: string[]) => void;
  loopEnabled: boolean;
  loopStart: number;
  loopEnd: number;
  expandedTrackIds: Set<string>;
  automationLaneHeights?: Record<string, number>;
  parameterMetadata: ParameterMetadata[];
  loopSections?: SongSection[];
  onDroppedLoop?: (paths: string[], trackId: string | null, sample: number, options: { stretchFactor?: number }) => void;
  onDroppedFiles?: (paths: string[], trackId: string | null, sample: number) => void;
  renderTempoLane?: (viewport: { currentBpm: number; width: number; startTick: number; endTick: number; tickToX: (tick: number) => number; xToTick: (x: number) => number }) => ReactNode;
  renderChordLane?: (viewport: { currentBpm: number; width: number; startTick: number; endTick: number; tickToX: (tick: number) => number; xToTick: (x: number) => number; trackAt: ChordDropTrackAt }) => ReactNode;
  onCreateMidiClip?: (trackId: string, sample: number) => void;
}

interface ViewState { startSample: number; samplesPerPixel: number }
/** Geometry shared by the tempo lane and arrangement clips, in CSS pixels. */
export function timelineTempoViewport(view: ViewState, width: number, timebase: Viewport) {
  return {
    currentBpm: timebase.tempoBpm,
    width,
    startTick: sampleToBeatTick(view.startSample, timebase),
    endTick: sampleToBeatTick(view.startSample + width * view.samplesPerPixel, timebase),
    tickToX: (tick: number) => (beatTickToSample(tick, timebase) - view.startSample) / view.samplesPerPixel,
    xToTick: (x: number) => sampleToBeatTick(view.startSample + x * view.samplesPerPixel, timebase),
  };
}

/** Visible loop span shared by ruler, tempo and tracks, without false viewport-edge borders. */
export function timelineLoopPixels(start: number, end: number, view: ViewState, width: number) {
  if (end <= start || width <= 0 || view.samplesPerPixel <= 0) return null;
  const left = (start - view.startSample) / view.samplesPerPixel;
  const right = (end - view.startSample) / view.samplesPerPixel;
  if (right <= 0 || left >= width) return null;
  return {
    left: Math.max(0, left),
    width: Math.min(width, right) - Math.max(0, left),
    startVisible: left >= 0,
    endVisible: right <= width,
  };
}

interface PeakQueryResponse { data: number[]; start_frame: number; end_frame: number; clamped: boolean }
type DragKind = "move" | ClipEdge;
interface DragState {
  kind: DragKind;
  pointerId: number;
  primary: LocatedClip;
  clips: LocatedClip[];
  pointerStartX: number;
  pointerStartY: number;
  deltaSamples: number;
  trackDelta: number;
  duplicate: boolean;
  altPressed?: boolean;
}
interface RubberBand { startX: number; startY: number; x: number; y: number }
type MarkerPosition = { type: "absolute"; start: number } | { type: "musical"; start: ReturnType<typeof sampleToBeatTick> };
type EditorState =
  | { kind: "marker-add"; x: number; y: number; position: MarkerPosition }
  | { kind: "marker-rename"; x: number; y: number; markerId: string; initial: string }
  | { kind: "clip-color"; x: number; y: number; clipId: string; initial: string | null };
interface MenuState { x: number; y: number; clipId: string | null; markerId?: string | null; trackId?: string | null; sample?: number }

export interface TimelineRef {
  remove: () => void;
  duplicate: () => void;
  split: () => void;
  zoom: (factor: number) => void;
  fit: () => void;
  focusRange: (start: number, end: number) => void;
}

const Timeline = forwardRef<TimelineRef, Props>((props, ref) => {
  const { t, th, language } = useI18n();
  const {
    tracks: sourceTracks,
    projectTracks: sourceProjectTracks = sourceTracks,
    trackGroups,
    markers: sourceMarkers,
    sampleRate,
    tempoBpm,
    tempoChanges = [],
    meterSegments = [],
    revision,
    magicCommit,
    playheadSample,
    playing,
    selectedClipIds,
    lastSelectedClipId,
    snapMode,
    onSnapModeChange,
    onSelectionChange,
    onApplyBatch,
    onApplyInternalBatch,
    onConsolidate,
    loopEnabled: sourceLoopEnabled,
    loopStart: sourceLoopStart,
    loopEnd: sourceLoopEnd,
    expandedTrackIds,
    parameterMetadata,
  } = props;
  // 確定直後、バックエンドの反映が届くまでは確定後の姿を重ねて表示する（編集前の形を見せない）。
  const { view: held, hold: holdTimeline } = useTimelineHolds({
    tracks: sourceTracks, projectTracks: sourceProjectTracks, markers: sourceMarkers,
    loopEnabled: sourceLoopEnabled, loopStart: sourceLoopStart, loopEnd: sourceLoopEnd,
  }, props.projectScope);
  const { tracks, projectTracks, markers } = held;
  const { enabled: loopEnabled, start: loopStart, end: loopEnd } = held.loop;

  const tempoLaneOpen = Boolean(props.renderTempoLane);
  const chordLaneOpen = Boolean(props.renderChordLane);
  const trackLayouts = useMemo(() => {
    let currentTop = RULER_HEIGHT_PX + (tempoLaneOpen ? 110 : 0) + (chordLaneOpen ? CHORD_LANE_HEIGHT : 0);
    return tracks.map((track) => {
      const isExpanded = expandedTrackIds.has(track.track_id);
      const top = currentTop;
      const automationHeight = isExpanded ? (track.automation ?? []).reduce((sum, lane) => sum + (props.automationLaneHeights?.[lane.id] ?? DEFAULT_AUTOMATION_LANE_HEIGHT), 0) : 0;
      const height = LANE_HEIGHT_PX + automationHeight + (isExpanded ? 40 : 0);

      let laneTop = top + LANE_HEIGHT_PX;
      const lanes = (isExpanded ? (track.automation ?? []) : []).map((lane) => {
        const height = props.automationLaneHeights?.[lane.id] ?? DEFAULT_AUTOMATION_LANE_HEIGHT;
        const result = { lane, top: laneTop, height };
        laneTop += height;
        return result;
      });

      currentTop += height;

      return {
        trackId: track.track_id,
        top,
        height,
        isExpanded,
        lanes,
      };
    });
  }, [tracks, expandedTrackIds, tempoLaneOpen, chordLaneOpen, props.automationLaneHeights]);

  const loopDragStartRef = useRef<number | null>(null);
  const [loopDragStart, setLoopDragStart] = useState<number | null>(null);
  const [draggedLoopEnd, setDraggedLoopEnd] = useState<number | null>(null);
  const glRef = useRef<HTMLCanvasElement>(null);
  const overlayRef = useRef<HTMLCanvasElement>(null);
  const stickyRulerRef = useRef<HTMLCanvasElement>(null);
  const stickyRulerContextRef = useRef<CanvasRenderingContext2D | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const toolbarRef = useRef<HTMLDivElement>(null);
  const horizontalScrollRef = useRef<HTMLDivElement>(null);
  const rendererRef = useRef<WebGL2Renderer | null>(null);
  const peaksRef = useRef<Map<string, PeakData>>(new Map());
  const pendingPeaksRef = useRef<Map<string, string>>(new Map());
  const tracksRef = useRef(projectTracks);
  const clipboardRef = useRef<{ revision: number; clips: LocatedClip[] } | null>(null);
  const dragRef = useRef<DragState | null>(null);
  const [dragVersion, setDragVersion] = useState(0);
  const [hoverEdge, setHoverEdge] = useState<{ id: string; kind: ClipEdge } | null>(null);
  const clearHover = useCallback(() => {
    setHoverEdge(null);
    if (containerRef.current) containerRef.current.style.cursor = "";
  }, []);
  const cancelClipDrag = useCallback(() => {
    const drag = dragRef.current;
    if (!drag) return;
    dragRef.current = null;
    clearHover();
    setDragVersion(n => n + 1);
    const container = containerRef.current;
    if (container?.hasPointerCapture?.(drag.pointerId)) container.releasePointerCapture(drag.pointerId);
  }, [clearHover]);
  useEffect(() => {
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && dragRef.current) {
        event.preventDefault();
        cancelClipDrag();
      }
    };
    window.addEventListener("keydown", escape, true);
    window.addEventListener("blur", cancelClipDrag);
    return () => {
      window.removeEventListener("keydown", escape, true);
      window.removeEventListener("blur", cancelClipDrag);
    };
  }, [cancelClipDrag]);
  const seekingRef = useRef(false);
  const [view, setView] = useState<ViewState>({ startSample: 0, samplesPerPixel: sampleRate / 100 });
  const [rubberBand, setRubberBand] = useState<RubberBand | null>(null);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [editor, setEditor] = useState<EditorState | null>(null);
  useLayoutEffect(() => {
    if (!menu || !menuRef.current) return;
    const rect = menuRef.current.getBoundingClientRect();
    const x = Math.max(8, Math.min(menu.x, window.innerWidth - rect.width - 8));
    const y = Math.max(8, Math.min(menu.y, window.innerHeight - rect.height - 8));
    if (x !== menu.x || y !== menu.y) setMenu(current => current ? { ...current, x, y } : null);
  }, [menu]);
  const menuOpen = menu !== null;
  useEffect(() => {
    if (!menuOpen) return;
    menuRef.current?.querySelectorAll<HTMLButtonElement>("button").forEach(button => button.setAttribute("role", "menuitem"));
    menuRef.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !menuRef.current?.contains(event.target)) setMenu(null);
    };
    const dismissOnScroll = (event: Event) => {
      if (event.target instanceof Node && menuRef.current?.contains(event.target)) return;
      setMenu(null);
    };
    document.addEventListener("pointerdown", dismiss, true);
    document.addEventListener("scroll", dismissOnScroll, true);
    window.addEventListener("resize", dismissOnScroll);
    return () => {
      document.removeEventListener("pointerdown", dismiss, true);
      document.removeEventListener("scroll", dismissOnScroll, true);
      window.removeEventListener("resize", dismissOnScroll);
    };
  }, [menuOpen]);
  const [followPlayhead, setFollowPlayhead] = useState(() => readEditorPreferences().followPlayhead);
  useEffect(() => subscribeEditorPreferences(preferences => setFollowPlayhead(preferences.followPlayhead)), []);
  const [markerDrag, setMarkerDrag] = useState<{ id: string; startX: number; originalSample: number; altPressed?: boolean } | null>(null);
  const [markerDragDelta, setMarkerDragDelta] = useState<number>(0);
  const [peakVersion, setPeakVersion] = useState(0);
  const [peakError, setPeakError] = useState<string | null>(null);
  const [surfaceVersion, setSurfaceVersion] = useState(0);
  // 最新の描画関数。ResizeObserver から同一フレームで同期描画するために保持する。
  const paintTimelineRef = useRef<(() => void) | null>(null);
  const [viewportContentHeight, setViewportContentHeight] = useState(0);
  // The WebGL/2D canvases bake theme colors into each frame, so a theme switch needs a redraw.
  const [themeVersion, setThemeVersion] = useState(0);
  // Title text follows the same theme palette as the WebGL clip body beneath it.
  const titlePalette = useMemo(() => timelinePalette(), [themeVersion]);
  useEffect(() => {
    const onThemeChange = () => setThemeVersion((version) => version + 1);
    window.addEventListener(THEME_CHANGE_EVENT, onThemeChange);
    return () => window.removeEventListener(THEME_CHANGE_EVENT, onThemeChange);
  }, []);
  const located = useMemo(() => locateClips(tracks), [tracks]);
  const projectClips = useMemo(() => projectTracks === tracks ? located : locateClips(projectTracks), [located, projectTracks, tracks]);
  tracksRef.current = projectTracks;

  // Tempo-map-only viewport for clip timebase conversion. The tick<->sample
  // helpers ignore the pixel geometry, so this stays valid before the canvas is
  // mounted and in callbacks that must not depend on layout.
  const timebase = useMemo<Viewport>(() => ({
    startSample: view.startSample,
    endSample: view.startSample + view.samplesPerPixel,
    widthPx: 1,
    heightPx: 1,
    trackCount: tracks.length,
    laneHeightPx: LANE_HEIGHT_PX,
    sampleRate,
    tempoBpm,
    tempoChanges,
    dpr: 1,
  }), [sampleRate, tempoBpm, tempoChanges, tracks.length, view.startSample, view.samplesPerPixel]);

  const groupPreviews = useMemo(() => {
    const byId = new Map(projectTracks.map(track => [track.track_id, track]));
    const previews = new Map<string, ReturnType<typeof groupPreviewRegions>>();
    for (const group of trackGroups ?? []) {
      if (!group.collapsed) continue;
      const clips = group.members.flatMap(id => byId.get(id)?.clips ?? []);
      previews.set(group.bus, groupPreviewRegions(clips, timebase));
    }
    return previews;
  }, [projectTracks, trackGroups, timebase]);
  const recording = props.recording;
  const recordingTop = recording && trackLayouts.find(layout => layout.trackId === recording.armed_track)?.top;
  const captureEnd = recording ? (recording.preview_start_sample ?? 0) + recording.preview_frames : 0;
  const projectEnd = Math.max(sampleRate, projectEndSample(projectTracks, timebase), captureEnd);

  const buildViewport = useCallback((): Viewport | null => {
    const canvas = glRef.current;
    if (!canvas || canvas.clientWidth <= 0 || canvas.clientHeight <= 0) return null;
    const dpr = window.devicePixelRatio || 1;
    return {
      startSample: view.startSample,
      endSample: view.startSample + view.samplesPerPixel * canvas.clientWidth,
      widthPx: Math.round(canvas.clientWidth * dpr),
      heightPx: Math.round(canvas.clientHeight * dpr),
      trackCount: tracks.length,
      laneHeightPx: LANE_HEIGHT_PX * dpr,
      sampleRate,
      tempoBpm,
      tempoChanges,
      meterSegments,
      dpr,
    };
  }, [sampleRate, tempoBpm, tempoChanges, meterSegments, tracks.length, view]);

  const quantize = useCallback((sample: number, forceOff = false) => {
    if (snapMode === "off" || forceOff) {
      return Math.max(0, Math.round(sample));
    }
    const vp = buildViewport();
    if (!vp) return Math.max(0, Math.round(sample));

    let tickInterval = 960_000; // default 1/4 (beat)
    if (snapMode === "bar") {
      const currentTick = sampleToBeatTick(sample, vp);
      return beatTickToSample(nearestBarTick(currentTick, meterSegments), vp);
    } else if (snapMode === "1/2") {
      tickInterval = 960_000 * 2;
    } else if (snapMode === "1/4" || snapMode === "beat") {
      tickInterval = 960_000;
    } else if (snapMode === "1/8") {
      tickInterval = 480_000;
    } else if (snapMode === "1/16") {
      tickInterval = 240_000;
    } else if (snapMode === "1/32") {
      tickInterval = 120_000;
    } else if (snapMode === "1/2t") {
      tickInterval = 1280000;
    } else if (snapMode === "1/4t") {
      tickInterval = 640000;
    } else if (snapMode === "1/8t") {
      tickInterval = 320000;
    } else if (snapMode === "1/16t") {
      tickInterval = 160000;
    } else if (snapMode === "auto") {
      const beatSamples = (sampleRate * 60) / tempoBpm;
      const beatPixels = beatSamples / view.samplesPerPixel;
      if (beatPixels >= 96) {
        tickInterval = 240_000; // 1/16
      } else if (beatPixels >= 24) {
        tickInterval = 960_000; // 1/4
      } else {
        tickInterval = 960_000 * 4; // bar
      }
    }

    const currentTick = sampleToBeatTick(sample, vp);
    const snappedTick = Math.max(0, Math.round(currentTick / tickInterval) * tickInterval);
    return beatTickToSample(snappedTick, vp);
  }, [snapMode, sampleRate, tempoBpm, meterSegments, view.samplesPerPixel, buildViewport]);

  useLayoutEffect(() => {
    if (!glRef.current || !overlayRef.current) return;
    try { rendererRef.current = new WebGL2Renderer(glRef.current, overlayRef.current); }
    catch (error) { console.error("WebGL2Renderer init failed:", error); }
    return () => { rendererRef.current?.destroy(); rendererRef.current = null; };
  }, []);

  useLayoutEffect(() => {
    stickyRulerContextRef.current = stickyRulerRef.current?.getContext("2d") ?? null;
    return () => { stickyRulerContextRef.current = null; };
  }, []);

  useEffect(() => {
    const canvas = glRef.current;
    if (!canvas || typeof ResizeObserver === "undefined") return;
    // Resize and draw together, synchronously: ResizeObserver runs after layout
    // and before paint in the same frame, so the bitmap is never shown stretched.
    // Deferring to the next rAF left one frame of the old picture scaled to the
    // new CSS size (MIDI dock / side panel toggles flickered).
    const observer = new ResizeObserver(() => {
      paintTimelineRef.current?.();
      setSurfaceVersion((version) => version + 1);
    });
    observer.observe(canvas);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const timeline = containerRef.current;
    const viewport = timeline?.closest<HTMLElement>(".timeline-viewport");
    if (!timeline || !viewport) return;

    const measure = () => {
      const nextHeight = Math.max(0, viewport.clientHeight
        - (toolbarRef.current?.offsetHeight ?? 0));
      setViewportContentHeight((current) => Math.abs(current - nextHeight) > 1 ? nextHeight : current);
    };
    measure();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", measure);
      return () => window.removeEventListener("resize", measure);
    }

    // Observe the fixed-height viewport, not the canvas/container whose size is
    // derived from this measurement, so resizing the timeline cannot loop.
    const observer = new ResizeObserver(measure);
    observer.observe(viewport);
    return () => observer.disconnect();
  }, [tempoLaneOpen, chordLaneOpen]);

  useEffect(() => {
    const liveClipIds = new Set(projectTracks.flatMap((track) => track.clips.map((clip) => clip.clip_id)));
    for (const clipId of garbageCollectPeakCache(peaksRef.current, pendingPeaksRef.current, liveClipIds)) {
      rendererRef.current?.deletePeaks(clipId);
    }
  }, [projectTracks]);

  const loadVisiblePeaks = useCallback((vp: Viewport) => {
    for (let ti = 0; ti < tracks.length; ti++) {
      const track = tracks[ti];
      const groups = groupPreviews.get(track.track_id);
      const clips = groups ? [...track.clips, ...groups.flatMap(region => region.clips)] : track.clips;
      for (const clip of clips) {
        if (clip.content.type !== "audio" || pendingPeaksRef.current.has(clip.clip_id)) continue;
        const geometry = clipToPixels(clip, ti, vp);
        if (!geometry) continue;
        const source = clip.content.value;
        const period = clip.region_window?.period;
        const sourcePass = period && clip.extent.type === "musical"
          ? beatTickToSample(clipStartTick(clip, vp) + period, vp) - clipStartSample(clip, vp)
          : period ?? (source.stretch.type === "rate" ? source.source_len * source.stretch.value : source.source_len);
        const clipSamples = clipLengthSamples(clip, vp);
        const isRepeated = source.looped === true && sourcePass > 0 && clipSamples > 0;
        const periodWidthPx = isRepeated ? geometry.fullW * sourcePass / clipSamples : 0;
        const plan = isRepeated
          ? loopedPeakQueryPlan(source.source_start, source.source_len, periodWidthPx)
          : peakQueryPlan(source.source_start, source.source_len, geometry.fullX, geometry.fullW, vp.widthPx, vp.dpr);
        if (!plan) continue;
        const { startFrame: sourceStart, endFrame: sourceEnd, bins,
          visibleStartFrame, visibleEndFrame, visibleBins } = plan;
        if (!needsPeakRequest(peaksRef.current, {
          clipId: clip.clip_id, mediaId: clip.content.value.media_id,
          startFrame: sourceStart, endFrame: sourceEnd, bins,
          visibleStartFrame, visibleEndFrame, visibleBins,
        })) continue;
        const mediaId = clip.content.value.media_id;
        const requestToken = `${mediaId}:${sourceStart}:${sourceEnd}:${bins}:${crypto.randomUUID()}`;
        pendingPeaksRef.current.set(clip.clip_id, requestToken);
        const queryChannel = (channel: number) => invoke<PeakQueryResponse>("query_peaks_with_coverage", {
          mediaId, channel, startFrame: sourceStart, endFrame: sourceEnd, bins,
        });
        void Promise.all([queryChannel(0), queryChannel(1).catch(() => null)]).then(([response, right]) => {
          const liveClip = tracksRef.current.flatMap((track) => track.clips)
            .find((candidate) => candidate.clip_id === clip.clip_id);
          if (pendingPeaksRef.current.get(clip.clip_id) !== requestToken
            || liveClip?.content.type !== "audio" || liveClip.content.value.media_id !== mediaId) return;
          const data = Float32Array.from(response.data);
          if (right && right.data.length === response.data.length) {
            for (let index = 0; index < data.length; index += 2) {
              data[index] = Math.min(data[index], right.data[index]);
              data[index + 1] = Math.max(data[index + 1], right.data[index + 1]);
            }
          }
          if (data.length !== bins * 2) {
            console.warn("query_peaks returned an unexpected bin count", { requested: bins, returned: data.length / 2, sourceStart, sourceEnd });
            return;
          }
          if (response.clamped) console.warn("query_peaks range was clamped", {
            requested: [sourceStart, sourceEnd], covered: [response.start_frame, response.end_frame],
          });
          const peak: PeakData = { data, bins: data.length / 2, mediaId,
            startFrame: response.start_frame, endFrame: response.end_frame };
          peaksRef.current.set(clip.clip_id, peak);
          rendererRef.current?.updatePeaks(clip.clip_id, peak);
          setPeakError(null);
          setPeakVersion((version) => version + 1);
        }).catch((error) => {
          if (pendingPeaksRef.current.get(clip.clip_id) === requestToken) {
            setPeakError(error instanceof Error ? error.message : String(error));
          }
        }).finally(() => {
          if (pendingPeaksRef.current.get(clip.clip_id) === requestToken) {
            pendingPeaksRef.current.delete(clip.clip_id);
          }
        });
      }
    }
  }, [tracks, groupPreviews, peakVersion]);

  const edgePreview = useMemo(() => {
    const drag = dragRef.current;
    if (!drag || drag.kind === "move" || Math.abs(drag.deltaSamples) < 4) return null;
    const source = drag.primary.clip;
    const edit = edgeEdit(source, drag.kind, drag.deltaSamples, s => quantize(s, drag.altPressed), timebase);
    if (!edit) return null;
    return { clip: drag.kind === "loop-end" ? repeatPreview(source, edit.preview, timebase) : edit.preview,
      limited: edit.limited };
  }, [dragVersion, quantize, timebase]);
  const previewTracks = useMemo(() => {
    const drag = dragRef.current;
    if (!drag) return tracks;
    if (drag.kind !== "move") {
      if (!edgePreview) return tracks;
      return tracks.map((track, i) => i !== drag.primary.trackIndex ? track : {
        ...track, clips: track.clips.map(c => c.clip_id === edgePreview.clip.clip_id ? edgePreview.clip : c),
      });
    }
    const moved = new Map<string, ClipDetail>();
    for (const item of drag.clips) {
      moved.set(item.clip.clip_id, {
        ...item.clip,
        placement: placementAt(
          quantize(clipStartSample(item.clip, timebase) + drag.deltaSamples, drag.altPressed),
          item.clip,
          timebase,
        ),
      });
    }

    const activeClips = Array.from(moved.values());

    const rawPreviewTracks = tracks.map((track, targetIndex) => {
      const clips = track.clips.filter((clip) => !moved.has(clip.clip_id));
      const incoming = drag.clips
        .filter((item) => item.trackIndex + drag.trackDelta === targetIndex)
        .map((item) => moved.get(item.clip.clip_id)!);
      return {
        ...track,
        clips: [...clips, ...incoming],
      };
    });

    return rawPreviewTracks.map((track) => {
      const trackActiveClips = activeClips.filter((ac) => track.clips.some((tc) => tc.clip_id === ac.clip_id));
      if (trackActiveClips.length === 0) return track;

      const activeIds = new Set(trackActiveClips.map((c) => c.clip_id));
      let existingIntervals = track.clips
        .filter((c) => !activeIds.has(c.clip_id))
        .map((c) => ({
          clip: c,
          start: clipStartSample(c, timebase),
          end: clipEndSample(c, timebase),
        }));

      for (const active of trackActiveClips) {
        const activeStart = clipStartSample(active, timebase);
        const activeEnd = clipEndSample(active, timebase);
        const nextIntervals: typeof existingIntervals = [];

        for (const existing of existingIntervals) {
          if (existing.end <= activeStart || existing.start >= activeEnd) {
            nextIntervals.push(existing);
            continue;
          }
          if (activeStart <= existing.start && activeEnd >= existing.end) {
            continue;
          }
          if (existing.start < activeStart && existing.end > activeStart && existing.end <= activeEnd) {
            nextIntervals.push({
              clip: withExtentSamples(existing.clip, activeStart - existing.start, existing.start, timebase),
              start: existing.start,
              end: activeStart,
            });
            continue;
          }
          if (existing.start >= activeStart && existing.start < activeEnd && existing.end > activeEnd) {
            nextIntervals.push({
              clip: {
                ...withExtentSamples(existing.clip, existing.end - activeEnd, activeEnd, timebase),
                placement: placementAt(activeEnd, existing.clip, timebase),
              },
              start: activeEnd,
              end: existing.end,
            });
            continue;
          }
          if (existing.start < activeStart && existing.end > activeEnd) {
            nextIntervals.push({
              clip: withExtentSamples(existing.clip, activeStart - existing.start, existing.start, timebase),
              start: existing.start,
              end: activeStart,
            });
            nextIntervals.push({
              clip: {
                ...withExtentSamples(existing.clip, existing.end - activeEnd, activeEnd, timebase),
                clip_id: `${existing.clip.clip_id}-preview-split`,
                placement: placementAt(activeEnd, existing.clip, timebase),
              },
              start: activeEnd,
              end: existing.end,
            });
          }
        }
        existingIntervals = nextIntervals;
      }

      return {
        ...track,
        clips: [...existingIntervals.map((item) => item.clip), ...trackActiveClips],
      };
    });
  }, [tracks, dragVersion, quantize, timebase, edgePreview]);
  const magicClipIds = useMemo(() => magicCommit?.clipIds.filter((id) =>
    previewTracks.some((track) => track.clips.some((clip) => clip.clip_id === id)),
  ) ?? [], [magicCommit, previewTracks]);
  const magicArrival = useMagicArrival(magicCommit, revision, null, magicClipIds);
  const magicTrackIds = useMemo(() => magicCommit?.trackIds.filter((id) =>
    previewTracks.some((track) => track.track_id === id),
  ) ?? [], [magicCommit, previewTracks]);
  const magicTrackArrival = useMagicArrival(magicCommit, revision, null, magicTrackIds, "track");

  const paintTimeline = useCallback(() => {
      const vp = buildViewport();
      if (!vp || !glRef.current || !overlayRef.current) return;
      if (glRef.current!.width !== vp.widthPx || glRef.current!.height !== vp.heightPx
        || overlayRef.current!.width !== vp.widthPx || overlayRef.current!.height !== vp.heightPx) {
        rendererRef.current?.resize(vp.widthPx, vp.heightPx);
      }
      const stickyRuler = stickyRulerRef.current;
      const stickyRulerHeight = Math.round(RULER_HEIGHT_PX * vp.dpr);
      if (stickyRuler && (stickyRuler.width !== vp.widthPx || stickyRuler.height !== stickyRulerHeight)) {
        stickyRuler.width = vp.widthPx;
        stickyRuler.height = stickyRulerHeight;
      }
      if (stickyRulerContextRef.current) drawTimelineRuler(stickyRulerContextRef.current, vp, true);
      rendererRef.current?.draw(
        vp,
        previewTracks,
        selectedClipIds,
        peaksRef.current,
        false, // The shared DOM overlay paints the loop above all three lanes.
        0,
        0,
        trackLayouts,
        props.trackColors,
        groupPreviews,
      );
      loadVisiblePeaks(vp);
  }, [buildViewport, loadVisiblePeaks, previewTracks, selectedClipIds, trackLayouts, props.trackColors, groupPreviews]);
  useLayoutEffect(() => {
    paintTimelineRef.current = paintTimeline;
    return () => { paintTimelineRef.current = null; };
  }, [paintTimeline]);

  useEffect(() => {
    return scheduleRaf(paintTimeline);
  }, [paintTimeline, peakVersion, surfaceVersion, themeVersion]);

  useEffect(() => {
    if (!playing || !followPlayhead) return;
    const vp = buildViewport();
    if (!vp) return;
    const visible = vp.endSample - vp.startSample;
    if (playheadSample > vp.startSample + visible * 0.9 || playheadSample < vp.startSample) {
      const maxStart = Math.max(0, projectEnd - visible);
      setView((current) => ({ ...current, startSample: Math.min(maxStart, Math.max(0, playheadSample - visible * 0.15)) }));
    }
  }, [buildViewport, followPlayhead, playheadSample, playing, projectEnd]);

  const zoom = useCallback((factor: number, anchorCssX?: number) => {
    const width = glRef.current?.clientWidth ?? 1;
    const anchor = anchorCssX ?? width / 2;
    setView((current) => {
      const spp = Math.max(MIN_SAMPLES_PER_PIXEL, Math.min(MAX_SAMPLES_PER_PIXEL, current.samplesPerPixel * factor));
      const anchorSample = current.startSample + anchor * current.samplesPerPixel;
      const maxStart = Math.max(0, projectEnd - spp * width);
      return { samplesPerPixel: spp, startSample: Math.min(maxStart, Math.max(0, anchorSample - anchor * spp)) };
    });
  }, [projectEnd]);
  const fit = useCallback(() => {
    const width = glRef.current?.clientWidth ?? 1;
    setView({ startSample: 0, samplesPerPixel: Math.max(MIN_SAMPLES_PER_PIXEL, (projectEnd * 1.05) / width) });
  }, [projectEnd]);

  const initialFit = useRef(false);
  useEffect(() => {
    if (!initialFit.current && projectTracks.some(track => track.clips.length) && (glRef.current?.clientWidth ?? 0) > 0) {
      initialFit.current = true;
      fit();
    }
  }, [projectTracks, fit, surfaceVersion]);

  const onWheel = useCallback((event: WheelEvent) => {
    if (event.ctrlKey || event.metaKey) {
      event.preventDefault();
      const rect = containerRef.current!.getBoundingClientRect();
      const factor = Math.exp(event.deltaY * 0.005);
      zoom(factor, event.clientX - rect.left);
    } else {
      const delta = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.shiftKey ? event.deltaY : 0;
      if (delta) {
        event.preventDefault();
        setView((current) => {
          const maxStart = Math.max(0, projectEnd - current.samplesPerPixel * (glRef.current?.clientWidth ?? 1));
          return { ...current, startSample: Math.max(0, Math.min(maxStart, current.startSample + delta * current.samplesPerPixel)) };
        });
      }
    }
  }, [projectEnd, zoom]);

  useEffect(() => {
    const element = containerRef.current;
    if (!element) return;
    // WKWebView delivers pinch as cumulative GestureEvent scales rather than
    // Chromium's ctrl-wheel events. Convert successive scales to zoom steps.
    let lastScale: number | null = null;
    const startPinch = (event: Event) => {
      event.preventDefault();
      lastScale = 1;
    };
    const changePinch = (event: Event) => {
      if (lastScale === null || !("scale" in event) || !("clientX" in event)) return;
      const { scale, clientX } = event;
      if (typeof scale !== "number" || !Number.isFinite(scale) || scale <= 0 || typeof clientX !== "number") return;
      event.preventDefault();
      zoom(lastScale / scale, clientX - element.getBoundingClientRect().left);
      lastScale = scale;
    };
    const endPinch = (event: Event) => {
      if (lastScale !== null) event.preventDefault();
      lastScale = null;
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    element.addEventListener("gesturestart", startPinch, { passive: false });
    element.addEventListener("gesturechange", changePinch, { passive: false });
    element.addEventListener("gestureend", endPinch, { passive: false });
    return () => {
      element.removeEventListener("wheel", onWheel);
      element.removeEventListener("gesturestart", startPinch);
      element.removeEventListener("gesturechange", changePinch);
      element.removeEventListener("gestureend", endPinch);
    };
  }, [onWheel, zoom]);

  const pointerPosition = (event: React.PointerEvent) => {
    const rect = containerRef.current!.getBoundingClientRect();
    const target = event.target instanceof Element ? event.target : null;
    const stickyRuler = target?.closest(".timeline-marker-lane");
    const rulerRect = stickyRuler?.getBoundingClientRect();
    return {
      x: event.clientX - rect.left,
      y: rulerRect ? event.clientY - rulerRect.top : event.clientY - rect.top,
    };
  };
  const seekAt = useCallback((cssX: number, bypassSnap = false) => {
    const vp = buildViewport();
    if (!vp) return;
    const sample = Math.max(0, Math.round(xToSample(cssX * vp.dpr, vp)));
    void invoke("transport_control", { action: { action: "seek", sample: quantize(sample, bypassSnap) } });
  }, [buildViewport, quantize]);
  const hitTest = useCallback((cssX: number, cssY: number) => {
    if (cssY < RULER_HEIGHT_PX) return null;
    const vp = buildViewport();
    if (!vp) return null;
    const x = cssX * vp.dpr;
    const y = (cssY - RULER_HEIGHT_PX) * vp.dpr;
    for (let ti = tracks.length - 1; ti >= 0; ti--) {
      for (const clip of tracks[ti].clips) {
        const px = clipToPixels(clip, ti, { ...vp, heightPx: vp.heightPx - RULER_HEIGHT_PX * vp.dpr });
        if (!px) continue;
        px.y = (trackLayouts[ti].top - RULER_HEIGHT_PX + CLIP_BODY_INSET_PX) * vp.dpr;
        px.h = (LANE_HEIGHT_PX - 2 * CLIP_BODY_INSET_PX) * vp.dpr;
        if (x < px.x || x > px.x + px.w || y < px.y || y > px.y + px.h) continue;
        // Keep a central move area even when the clip is shorter than both handles.
        const edge = Math.min(RESIZE_EDGE_PX * vp.dpr, px.fullW / 3);
        // A viewport cut is not an editable edge.
        const right = px.fullX + px.fullW;
        let kind: DragKind = "move";
        if (px.fullX >= 0 && x - px.fullX < edge) kind = "trim-start";
        else if (right <= vp.widthPx && right - x < edge) {
          kind = y < px.y + px.h / 2 ? "loop-end" : "trim-end";
        }
        return { ...located.get(clip.clip_id)!, kind };
      }
    }
    return null;
  }, [buildViewport, located, tracks, trackLayouts]);

  const onPointerDown = useCallback((event: React.PointerEvent) => {
    if (event.button !== 0 || dragRef.current || isTextEditingTarget(event.target)
      || (event.target instanceof Element && event.target.closest("button"))) return;
    clearHover();
    setMenu(null);
    const { x, y } = pointerPosition(event);
    if (y < RULER_HEIGHT_PX) {
      seekingRef.current = true;
      const vp = buildViewport();
      const handle = (event.target as HTMLElement).closest<HTMLElement>("[data-loop-handle]")?.dataset.loopHandle;
      if (vp && (event.shiftKey || handle)) {
        const sample = Math.max(0, Math.round(xToSample(x * vp.dpr, vp)));
        const snapped = handle === "start" ? loopEnd : handle === "end" ? loopStart : quantize(sample, event.altKey);
        loopDragStartRef.current = snapped;
        setLoopDragStart(snapped);
        setDraggedLoopEnd(snapped);
      }
      event.currentTarget.setPointerCapture(event.pointerId);
      if (!event.shiftKey && !handle) seekAt(x, event.altKey);
      return;
    }
    containerRef.current?.focus({ preventScroll: true });
    const hit = hitTest(x, y);
    if (!hit) {
      if (!event.shiftKey) onSelectionChange(new Set(), null);
      setRubberBand({ startX: x, startY: y, x, y });
      event.currentTarget.setPointerCapture(event.pointerId);
      return;
    }
    let ids = new Set(selectedClipIds);
    if (event.shiftKey) ids.has(hit.clip.clip_id) ? ids.delete(hit.clip.clip_id) : ids.add(hit.clip.clip_id);
    else if (!ids.has(hit.clip.clip_id)) ids = new Set([hit.clip.clip_id]);
    onSelectionChange(ids, ids.has(hit.clip.clip_id) ? hit.clip.clip_id : null);
    if (!ids.has(hit.clip.clip_id)) return;
    const clips = [...ids].map((id) => located.get(id)).filter((item): item is LocatedClip => Boolean(item));
    if (hit.kind !== "move" && event.currentTarget instanceof HTMLElement) {
      event.currentTarget.style.cursor = hit.kind === "loop-end" ? "alias" : "ew-resize";
    }
    dragRef.current = { kind: hit.kind, pointerId: event.pointerId, primary: hit, clips, pointerStartX: event.clientX,
      pointerStartY: event.clientY, deltaSamples: 0, trackDelta: 0, duplicate: event.altKey };
    event.currentTarget.setPointerCapture(event.pointerId);
    setDragVersion((n) => n + 1);
  }, [buildViewport, quantize, hitTest, located, onSelectionChange, seekAt, selectedClipIds, loopStart, loopEnd, clearHover]);

  const onPointerMove = useCallback((event: React.PointerEvent) => {
    const { x, y } = pointerPosition(event);
    if (markerDrag) {
      const deltaSamples = Math.round((event.clientX - markerDrag.startX) * view.samplesPerPixel);
      setMarkerDragDelta(deltaSamples);
      setMarkerDrag(prev => prev ? { ...prev, altPressed: event.altKey } : null);
      return;
    }
    if (seekingRef.current) {
      if (loopDragStartRef.current === null) seekAt(x, event.altKey);
      if (loopDragStartRef.current !== null) {
        const vp = buildViewport();
        if (vp) {
          const currentSample = Math.max(0, Math.round(xToSample(x * vp.dpr, vp)));
          const snapped = quantize(currentSample, event.altKey);
          setDraggedLoopEnd(snapped);
        }
      }
      return;
    }
    if (rubberBand) { setRubberBand({ ...rubberBand, x, y }); return; }
    const drag = dragRef.current;
    if (!drag) {
      // Hover affordance: resize cursor on clip edges, grab cursor over clip bodies.
      const hover = hitTest(x, y);
      const next = hover && hover.kind !== "move" ? { id: hover.clip.clip_id, kind: hover.kind } : null;
      setHoverEdge(old => old?.id === next?.id && old?.kind === next?.kind ? old : next);
      const cursor = !hover ? "" : hover.kind === "move" ? "grab" : hover.kind === "loop-end" ? "alias" : "ew-resize";
      if (event.currentTarget instanceof HTMLElement && event.currentTarget.style.cursor !== cursor) event.currentTarget.style.cursor = cursor;
      return;
    }
    if (drag.pointerId !== event.pointerId) return;
    drag.deltaSamples = Math.round((event.clientX - drag.pointerStartX) * view.samplesPerPixel);
    drag.altPressed = event.altKey;
    if (drag.kind === "move") {
      const min = -Math.min(...drag.clips.map((item) => item.trackIndex));
      const max = tracks.length - 1 - Math.max(...drag.clips.map((item) => item.trackIndex));
      const targetTrackIndex = trackLayouts.findIndex((layout) => y >= layout.top && y < layout.top + layout.height);
      const rawDelta = targetTrackIndex < 0
        ? (y < (trackLayouts[0]?.top ?? RULER_HEIGHT_PX) ? min : max)
        : targetTrackIndex - drag.primary.trackIndex;
      const candidate = Math.max(min, Math.min(max, rawDelta));
      const valid = drag.clips.every((item) => compatibleTrack(tracks[item.trackIndex + candidate], item.clip));
      if (valid) drag.trackDelta = candidate;
    }
    setDragVersion((n) => n + 1);
  }, [rubberBand, seekAt, tracks, trackLayouts, view.samplesPerPixel, buildViewport, quantize, markerDrag, hitTest]);

  const finishRubberBand = useCallback((band: RubberBand) => {
    const left = Math.min(band.startX, band.x), right = Math.max(band.startX, band.x);
    const top = Math.min(band.startY, band.y), bottom = Math.max(band.startY, band.y);
    const vp = buildViewport();
    if (!vp) return;
    const ids = new Set<string>();
    tracks.forEach((track, ti) => track.clips.forEach((clip) => {
      const px = clipToPixels(clip, ti, vp);
      if (!px) return;
      const x = px.x / vp.dpr, y = (trackLayouts[ti]?.top ?? RULER_HEIGHT_PX) + CLIP_BODY_INSET_PX;
      if (x + px.w / vp.dpr >= left && x <= right && y + LANE_HEIGHT_PX - 2 * CLIP_BODY_INSET_PX >= top && y <= bottom) ids.add(clip.clip_id);
    }));
    onSelectionChange(ids, [...ids].at(-1) ?? null);
  }, [buildViewport, onSelectionChange, trackLayouts, tracks]);

  const onPointerUp = useCallback((event: React.PointerEvent) => {
    if (markerDrag) {
      const snappedSample = quantize(markerDrag.originalSample + markerDragDelta, markerDrag.altPressed);
      const targetSample = Math.max(0, snappedSample);
      const marker = markers.find((m) => m.id === markerDrag.id);
      if (marker) {
        const vp = buildViewport();
        const position = marker.position.type === "musical"
          ? { type: "musical" as const, start: vp ? sampleToBeatTick(targetSample, vp) : marker.position.start }
          : { type: "absolute" as const, start: targetSample };
        void holdTimeline(onMarkers(markerPosition(markerDrag.id, position)), () => onApplyBatch({
          label: t("cmd.moveMarker"),
          commands: [{
            kind: "move_marker",
            payload: { marker_id: markerDrag.id, position }
          }]
        }), `marker:${markerDrag.id}`);
      }
      setMarkerDrag(null);
      setMarkerDragDelta(0);
      return;
    }
    if (seekingRef.current) {
      seekingRef.current = false;
      const anchor = loopDragStartRef.current;
      loopDragStartRef.current = null;
      const vp = buildViewport();
      if (anchor !== null && vp) {
        const { x } = pointerPosition(event);
        const endpoint = quantize(Math.max(0, Math.round(xToSample(x * vp.dpr, vp))), event.altKey);
        const start = Math.min(anchor, endpoint);
        const end = Math.max(anchor, endpoint);
        if (end > start) {
          void holdTimeline(onLoop(loopRegion({ enabled: true, start, end })), () => onApplyBatch({
            label: t("cmd.setLoopRegion"),
            commands: [{
              kind: "set_loop_region",
              payload: {
                enabled: true,
                start_sample: start,
                end_sample: end,
              }
            }]
          }), "loop");
        }
      }
      setLoopDragStart(null);
      setDraggedLoopEnd(null);
      return;
    }
    if (rubberBand) { finishRubberBand(rubberBand); setRubberBand(null); return; }
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    dragRef.current = null;
    clearHover();
    setDragVersion((n) => n + 1);
    if (Math.abs(drag.deltaSamples) < 4 && drag.trackDelta === 0) return;
    if (drag.kind === "move") {
      const activeClips: ClipDetail[] = drag.clips.map((item) => {
        const start = quantize(clipStartSample(item.clip, timebase) + drag.deltaSamples, drag.altPressed);
        return {
          ...item.clip,
          clip_id: drag.duplicate ? crypto.randomUUID() : item.clip.clip_id,
          placement: placementAt(start, item.clip, timebase),
        };
      });

      const virtualTracks = tracks.map((track) => {
        const clips = track.clips.filter((clip) => {
          if (drag.duplicate) return true;
          return !drag.clips.some((item) => item.clip.clip_id === clip.clip_id);
        });
        const incoming = activeClips.filter((clip, idx) => {
          const item = drag.clips[idx];
          return tracks[item.trackIndex + drag.trackDelta].track_id === track.track_id;
        });
        return {
          ...track,
          clips: [...clips, ...incoming],
        };
      });

      const overlapCmds = resolveOverlaps(virtualTracks, activeClips, timebase);

      const primaryCmds: Batch["commands"] = drag.clips.map((item, idx) => {
        const activeClip = activeClips[idx];
        if (drag.duplicate) return { kind: "duplicate_clip", payload: {
          source_clip_id: item.clip.clip_id, new_clip_id: activeClip.clip_id,
          target_track_id: tracks[item.trackIndex + drag.trackDelta].track_id, at: activeClip.placement,
        }};
        return { kind: "move_clip" as const, payload: { clip: item.clip.clip_id,
          to: activeClip.placement, track: tracks[item.trackIndex + drag.trackDelta].track_id } };
      });

      // 確定後の位置・トラックと重なり解消（削除・末尾トリム）を、反映が届くまで重ねて表示する。
      const overlap = overlapPrediction(overlapCmds);
      const moved = drag.clips.map((item, idx) => ({
        clipId: activeClips[idx].clip_id,
        trackId: tracks[item.trackIndex + drag.trackDelta].track_id,
        patch: { placement: activeClips[idx].placement },
        base: drag.duplicate ? activeClips[idx] : undefined,
      }));
      void holdTimeline(onTracks(clipEdits([...moved, ...overlap.edits], overlap.removals)), () => onApplyInternalBatch({
        label: drag.duplicate ? t("cmd.duplicateClips") : t("cmd.moveClips"), commands: [...primaryCmds, ...overlapCmds],
      }), `clips:${activeClips.map(item => item.clip_id).join(",")}`);
      return;
    }
    const clip = drag.primary.clip;
    const edit = edgeEdit(clip, drag.kind, drag.deltaSamples, s => quantize(s, drag.altPressed), timebase);
    if (!edit || edit.length.value === clip.extent.len) return;
    const edge = drag.kind === "loop-end" ? "loop_end" : drag.kind === "trim-start" ? "start" : "end";
    const { placement, extent, region_window: regionWindow, content } = edit.preview;
    void holdTimeline(onTracks(clipEdits([{ clipId: clip.clip_id, patch: { placement, extent, region_window: regionWindow, content } }])),
      () => onApplyBatch({ label: t("cmd.trimClip"), commands: [{ kind: "trim_clip", payload: {
        clip: clip.clip_id, edge, new_length: edit.length,
      }}] }), `clip:${clip.clip_id}`);
  }, [holdTimeline, buildViewport, seekAt, clearHover, finishRubberBand, markerDrag, markerDragDelta, markers, onApplyBatch, onApplyInternalBatch, quantize, rubberBand, timebase, tracks]);

  const selectedLocated = useCallback(() => [...selectedClipIds]
    .map((id) => projectClips.get(id)).filter((item): item is LocatedClip => Boolean(item)), [projectClips, selectedClipIds]);
  const copy = useCallback(() => {
    const clips = selectedLocated();
    clipboardRef.current = clips.length ? { revision, clips: structuredClone(clips) } : null;
  }, [revision, selectedLocated]);
  const remove = useCallback(() => {
    const clips = selectedLocated();
    if (!clips.length) return;
    onApplyBatch({ label: t("cmd.deleteClips"), commands: clips.map((item) => ({ kind: "delete_clip", payload: { clip: item.clip.clip_id } })) });
    onSelectionChange(new Set(), null);
  }, [onApplyBatch, onSelectionChange, selectedLocated]);
  const paste = useCallback((at = playheadSample) => {
    if (!clipboardRef.current) return;
    const { clips, revision: copiedAt } = clipboardRef.current;
    const starts = pasteStartSamples(clips.map((item) => clipStartSample(item.clip, timebase)), at);
    const activeClips: ClipDetail[] = clips.map((item, index) => ({
      ...item.clip,
      clip_id: crypto.randomUUID(),
      placement: placementAt(quantize(starts[index]), item.clip, timebase),
    }));

    const virtualTracks = projectTracks.map((track) => {
      const incoming = activeClips.filter((clip, idx) => clips[idx].track.track_id === track.track_id);
      return {
        ...track,
        clips: [...track.clips, ...incoming],
      };
    });

    const overlapCmds = resolveOverlaps(virtualTracks, activeClips, timebase);

    // The visible projection omits hidden MIDI and the original audio repeat grid.
    const primaryCmds: Batch["commands"] = clips.map((item, index) => ({ kind: "duplicate_clip", payload: {
      source_clip_id: item.clip.clip_id, new_clip_id: activeClips[index].clip_id,
      target_track_id: item.track.track_id, at: activeClips[index].placement,
      clipboard: { revision: copiedAt },
    }}));

    onApplyInternalBatch({ label: t("cmd.pasteClips"), commands: [...primaryCmds, ...overlapCmds] });
  }, [onApplyInternalBatch, playheadSample, projectTracks, quantize, timebase]);
  const duplicate = useCallback(() => {
    const clips = selectedLocated();
    if (!clips.length) return;
    const commands: Batch["commands"] = clips.map((item) => {
      const new_clip_id = crypto.randomUUID();
      const at = placementAt(clipEndSample(item.clip, timebase), item.clip, timebase);
      return {
        kind: "duplicate_clip",
        payload: {
          source_clip_id: item.clip.clip_id,
          new_clip_id,
          target_track_id: item.track.track_id,
          at,
        },
      };
    });
    onApplyBatch({ label: t("cmd.duplicateClips"), commands });
  }, [onApplyBatch, selectedLocated, timebase]);
  const split = useCallback(() => {
    const item = lastSelectedClipId ? located.get(lastSelectedClipId) : undefined;
    if (!item) return;
    const clipStart = clipStartSample(item.clip, timebase);
    const at = quantize(playheadSample) - clipStart;
    if (at <= 0 || at >= clipLengthSamples(item.clip, timebase)) return;
    onApplyBatch({ label: t("cmd.splitClip"), commands: [{ kind: "split_clip", payload: {
      clip: item.clip.clip_id, right_clip: crypto.randomUUID(),
      at: durationFromSamples(at, clipStart, item.clip, timebase),
    }}] });
  }, [lastSelectedClipId, located, onApplyBatch, playheadSample, quantize, timebase]);

  const renameMarker = useCallback((markerId: string, x: number, y: number) => {
    const marker = markers.find((m) => m.id === markerId);
    if (!marker) return;
    setEditor({ kind: "marker-rename", x, y, markerId, initial: marker.name });
  }, [markers]);

  const commitMarkerRename = useCallback((markerId: string, name: string) => {
    onApplyBatch({
      label: t("cmd.renameMarker"),
      commands: [{ kind: "rename_marker", payload: { marker_id: markerId, name } }]
    });
  }, [onApplyBatch]);

  const deleteMarker = useCallback((markerId: string) => {
    onApplyBatch({
      label: t("cmd.deleteMarker"),
      commands: [{ kind: "delete_marker", payload: { marker_id: markerId } }]
    });
  }, [onApplyBatch]);

  const toggleMute = useCallback(() => {
    const clips = selectedLocated();
    if (!clips.length) return;
    const muted = clips.some(item => !item.clip.muted);
    onApplyBatch({
      label: muted ? t("cmd.muteClip") : t("cmd.unmuteClip"),
      commands: clips.map(item => ({ kind: "set_clip_muted", payload: { clip_id: item.clip.clip_id, muted } }))
    });
  }, [selectedLocated, onApplyBatch]);

  const changeColor = useCallback((clipId: string, x: number, y: number) => {
    const item = located.get(clipId);
    if (!item) return;
    setEditor({ kind: "clip-color", x, y, clipId, initial: item.clip.color ?? null });
  }, [located]);

  const commitClipColor = useCallback((clipId: string, payloadColor: string | null) => {
    onApplyBatch({
      label: t("cmd.setClipColor"),
      commands: [{ kind: "set_clip_color", payload: { clip_id: clipId, color: payloadColor } }]
    });
  }, [onApplyBatch]);

  const toggleReverse = useCallback((clipId: string) => {
    const item = located.get(clipId);
    if (!item || item.clip.content.type !== "audio") return;
    const currentReversed = item.clip.reversed ?? false;
    onApplyBatch({
      label: currentReversed ? t("cmd.clipForward") : t("cmd.clipReverse"),
      commands: [{ kind: "set_clip_reversed", payload: { clip_id: clipId, reversed: !currentReversed } }]
    });
  }, [located, onApplyBatch]);

  const getCrossfadeTarget = useCallback(() => {
    if (selectedClipIds.size !== 2) return null;
    const clips = selectedLocated();
    if (clips.length !== 2) return null;
    const [c1, c2] = clips;
    if (c1.track.track_id !== c2.track.track_id) return null;

    const [left, right] = clipStartSample(c1.clip, timebase) < clipStartSample(c2.clip, timebase)
      ? [c1, c2] : [c2, c1];
    const leftEnd = clipEndSample(left.clip, timebase);
    const rightStart = clipStartSample(right.clip, timebase);

    if (leftEnd >= rightStart - 1) {
      return { left: left.clip, right: right.clip };
    }
    return null;
  }, [selectedClipIds, selectedLocated, timebase]);

  useImperativeHandle(ref, () => ({
    remove,
    duplicate,
    split,
    zoom,
    fit,
    focusRange: (start, end) => {
      const width = glRef.current?.clientWidth ?? 1;
      setFollowPlayhead(false);
      setView({ startSample: Math.max(0, start), samplesPerPixel: Math.max(MIN_SAMPLES_PER_PIXEL, (end - start) / width) });
    },
  }));

  const tracksHeight = trackLayouts.length > 0 ? trackLayouts[trackLayouts.length - 1].top + trackLayouts[trackLayouts.length - 1].height : RULER_HEIGHT_PX;
  const totalHeight = timelineContentHeight(viewportContentHeight, tracksHeight);
  const visibleSamples = view.samplesPerPixel * (glRef.current?.clientWidth ?? 1);
  const maxScroll = Math.max(0, projectEnd - visibleSamples);
  const visibleWidth = glRef.current?.clientWidth ?? 1;
  // Browsers cap layout dimensions. Keep the native scrollbar useful even for
  // long projects by mapping its track proportionally to the sample range.
  const scrollTrackWidth = Math.min(maxScroll / view.samplesPerPixel, 2_000_000);
  const scrollOffsetFromSamples = (sample: number) => maxScroll > 0 ? sample / maxScroll * scrollTrackWidth : 0;
  const samplesFromScrollOffset = (offset: number) => scrollTrackWidth > 0 ? offset / scrollTrackWidth * maxScroll : 0;

  useLayoutEffect(() => {
    const scrollbar = horizontalScrollRef.current;
    if (!scrollbar) return;
    const nextOffset = scrollOffsetFromSamples(view.startSample);
    if (Math.abs(scrollbar.scrollLeft - nextOffset) > 1) scrollbar.scrollLeft = nextOffset;
  }, [maxScroll, scrollTrackWidth, view.startSample]);
  const draggingLoop = loopDragStart !== null && draggedLoopEnd !== null && loopDragStart !== draggedLoopEnd;
  const loopPixels = (draggingLoop || loopEnabled) ? timelineLoopPixels(
    draggingLoop ? Math.min(loopDragStart, draggedLoopEnd) : loopStart,
    draggingLoop ? Math.max(loopDragStart, draggedLoopEnd) : loopEnd,
    view, visibleWidth,
  ) : null;
  const playheadLeft = (playheadSample - view.startSample) / view.samplesPerPixel;
  const playheadVisible = playheadLeft >= 0 && playheadLeft <= (glRef.current?.clientWidth ?? 0);

  const loopDrop = useLoopDrop((x, y) => {
    const container = containerRef.current;
    const target = document.elementFromPoint(x, y);
    const rect = container?.getBoundingClientRect();
    if (!container || !rect || !container.contains(target) || !rect.width || !rect.height) return null;
    const scale = rect.width / container.offsetWidth;
    const localY = (y - rect.top) / scale;
    const layout = target?.closest(".timeline-marker-lane") ? undefined
      : trackLayouts.find(item => localY >= item.top && localY < item.top + item.height);
    const track = tracks.find(item => item.track_id === layout?.trackId && item.kind === "audio");
    const sample = quantize(view.startSample + (x - rect.left) / scale * view.samplesPerPixel);
    // When the real bottom is scrolled off-screen, expose the provisional lane at the
    // bottom of the visible arrangement without changing the track layout or scroll position.
    const viewportBottom = Math.min(rect.bottom, container.closest(".timeline-viewport")?.getBoundingClientRect().bottom ?? rect.bottom);
    const newTrackTop = Math.max(RULER_HEIGHT_PX, Math.min(tracksHeight, (viewportBottom - rect.top) / scale - LANE_HEIGHT_PX));
    const targetBpm = props.tempoChanges?.reduce((bpm, change) => change.start_sample <= sample ? change.bpm : bpm, tempoBpm) ?? tempoBpm;
    return { sample, track, targetBpm, top: track && layout ? layout.top : newTrackTop };
  }, props.onDroppedLoop);

  const activeDrag = dragRef.current;
  const edgeHint = !activeDrag ? hoverEdge : activeDrag.kind === "move" ? null
    : { id: activeDrag.primary.clip.clip_id, kind: activeDrag.kind };
  const cancelPointer = (event: React.PointerEvent) => {
    if (dragRef.current?.pointerId === event.pointerId) cancelClipDrag();
  };
  const rulerHint = th("transport.loopRangeHint");
  const repeatViewport = { ...timebase, endSample: view.startSample + visibleWidth * view.samplesPerPixel };
  return <div className="timeline-editor">
    <div ref={toolbarRef} className="timeline-toolbar">
      <button type="button" onClick={fit} aria-label={t("timeline.fit")} title={`${t("timeline.fit")} (${shortcutHint("fit")})`}><Icon name="expand" /></button>
      <button type="button" className={followPlayhead ? "active" : ""} aria-label={t("timeline.follow")} title={t("timeline.follow")} aria-pressed={followPlayhead}
        onClick={() => { const value = !followPlayhead; setFollowPlayhead(value); writeFollowPlayhead(value); }}><Icon name="target" /></button>
      <label className="timeline-snap">{t("timeline.snap")}<select aria-label={t("timeline.snap")} value={snapMode} onChange={event => onSnapModeChange(event.target.value as SnapMode)}>
        <option value="off">{t("timeline.snapOff")}</option><option value="bar">{t("timeline.snapBar")}</option>
        {(["1/2", "1/4", "1/8", "1/16", "1/32", "1/2t", "1/4t", "1/8t", "1/16t"] as const).map(mode => <option key={mode} value={mode}>{mode}</option>)}
        <option value="auto">{t("timeline.snapAuto")}</option>
      </select></label>
    </div>
    <div ref={containerRef} className="timeline-container" tabIndex={-1} style={{ position: "relative", height: totalHeight, overflow: "clip" }}
      onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={onPointerUp}
      onPointerCancel={cancelPointer} onLostPointerCapture={cancelPointer}
      onPointerLeave={() => { if (!dragRef.current) clearHover(); }}
      onKeyDown={event => {
        // Only the region surface owns this shortcut, not its controls or portaled editors.
        if (event.target !== event.currentTarget || event.defaultPrevented || event.nativeEvent.isComposing
          || !(event.metaKey || event.ctrlKey) || event.shiftKey || event.altKey || event.key.toLowerCase() !== "a") return;
        event.preventDefault();
        if (event.repeat || dragRef.current || rubberBand) return;
        const ids = new Set(projectClips.keys());
        const anchor = lastSelectedClipId && located.has(lastSelectedClipId) ? lastSelectedClipId
          : located.keys().next().value ?? ids.values().next().value ?? null;
        onSelectionChange(ids, anchor);
      }}
      onContextMenu={(event) => {
        if (!(event.target instanceof Node) || !event.currentTarget.contains(event.target)
          || isTextEditingTarget(event.target)) return;
        event.preventDefault();
        const p = pointerPosition(event as unknown as React.PointerEvent);
        if (p.y < RULER_HEIGHT_PX) return;
        const hit = hitTest(p.x, p.y);
        if (hit && !selectedClipIds.has(hit.clip.clip_id)) onSelectionChange(new Set([hit.clip.clip_id]), hit.clip.clip_id);
        const layout = trackLayouts.find((item) => p.y >= item.top && p.y < item.top + item.height);
        const vp = buildViewport();
        const sample = vp ? quantize(Math.max(0, Math.round(xToSample(p.x * vp.dpr, vp)))) : 0;
        setMenu({ x: event.clientX, y: event.clientY, clipId: hit?.clip.clip_id ?? null, trackId: layout?.trackId ?? null, sample });
      }}>
      <canvas id="timeline-region-canvas" ref={glRef} style={{ position: "absolute", inset: 0, width: "100%", height: "100%" }} />
      {recording && recordingTop !== undefined && <RecordingWaveform recording={recording} view={view}
        width={visibleWidth} top={recordingTop + CLIP_BODY_INSET_PX} height={LANE_HEIGHT_PX - 2 * CLIP_BODY_INSET_PX} />}
      {peakError && <button className="timeline-peak-error" type="button" onClick={() => { setPeakError(null); setPeakVersion((version) => version + 1); }}>
        {t("timeline.waveformUnavailableRetry")}
      </button>}
      {loopDrop && <LoopDropPreview drop={loopDrop} view={view} timebase={timebase} meterSegments={meterSegments}
        laneHeight={LANE_HEIGHT_PX} width={visibleWidth} sections={props.loopSections} />}
      <FileDropPreview containerRef={containerRef} tracks={tracks} trackLayouts={trackLayouts} view={view}
        laneHeight={LANE_HEIGHT_PX} rulerHeight={RULER_HEIGHT_PX} playheadSample={playheadSample}
        quantize={quantize} onDroppedFiles={props.onDroppedFiles} />

      <canvas
        ref={stickyRulerRef}
        className="timeline-sticky-ruler"
        aria-hidden="true"
        style={{ position: "sticky", top: "var(--timeline-toolbar-height)", display: "block", width: "100%", height: RULER_HEIGHT_PX, marginBottom: -RULER_HEIGHT_PX, zIndex: 3, pointerEvents: "none" }}
      />

      {/* Marker Lane */}
      <div className="timeline-marker-lane" title={rulerHint ? (rulerHint.includes("Shift") ? rulerHint : `Shift + ${rulerHint}`) : undefined}
        onPointerDown={event => { event.stopPropagation(); onPointerDown(event); }}
        onPointerMove={event => { event.stopPropagation(); onPointerMove(event); }}
        onPointerUp={event => { event.stopPropagation(); onPointerUp(event); }}
        style={{ position: "sticky", left: 0, top: "var(--timeline-toolbar-height)", width: "100%", height: RULER_HEIGHT_PX, zIndex: 4, cursor: "pointer" }}
        onDoubleClick={(event) => {
          event.stopPropagation();
          const rect = event.currentTarget.getBoundingClientRect();
          const clickX = event.clientX - rect.left;
          const vp = buildViewport();
          if (!vp) return;
          const sample = Math.max(0, Math.round(xToSample(clickX * vp.dpr, vp)));
          const snapped = quantize(sample);
          const position: MarkerPosition = snapMode === "off"
            ? { type: "absolute", start: snapped }
            : { type: "musical", start: sampleToBeatTick(snapped, vp) };
          setEditor({ kind: "marker-add", x: event.clientX, y: event.clientY, position });
        }}
        onContextMenu={(event) => {
          event.preventDefault();
          event.stopPropagation();
        }}
      >
        {markers.map((marker) => {
          const vp = buildViewport();
          let sample = marker.position.type === "musical"
            ? (vp ? beatTickToSample(marker.position.start, vp) : marker.position.start)
            : marker.position.start;
          if (markerDrag && markerDrag.id === marker.id) {
            sample = quantize(sample + markerDragDelta, markerDrag.altPressed);
          }
          const left = (sample - view.startSample) / view.samplesPerPixel;
          if (left < 0 || left > (glRef.current?.clientWidth ?? 1000)) return null;
          return (
            <div
              key={marker.id}
              className="timeline-marker"
              style={{
                position: "absolute",
                left,
                top: MARKER_ROW_TOP_PX + 2,
                zIndex: 4,
                maxWidth: Math.max(10, Math.min(
                  (glRef.current?.clientWidth ?? 1000) - left,
                  ...markers.filter((other) => other.id !== marker.id).map((other) => {
                    const next = other.position.type === "musical"
                      ? (vp ? beatTickToSample(other.position.start, vp) : other.position.start)
                      : other.position.start;
                    return next > sample ? (next - sample) / view.samplesPerPixel - 3 : Infinity;
                  }),
                )),
                height: RULER_HEIGHT_PX - MARKER_ROW_TOP_PX - 4,
                lineHeight: "20px",
                backgroundColor: "var(--accent-soft)",
                borderRadius: 3,
                padding: "0 4px",
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
                color: "var(--text-primary)",
                fontSize: 11,
                cursor: "move",
              }}
              title={marker.name}
              onPointerDown={(e) => {
                e.stopPropagation();
                if (e.button === 0) { // Left click to drag
                  e.currentTarget.setPointerCapture(e.pointerId);
                  setMarkerDrag({ id: marker.id, startX: e.clientX, originalSample: sample });
                } else if (e.button === 2) { // Right click for context menu
                  e.preventDefault();
                  // The portaled menu uses viewport coordinates, independently
                  // of seeking in the sticky marker lane's local coordinates.
                  setMenu({ x: e.clientX, y: e.clientY, clipId: null, markerId: marker.id });
                }
              }}
            >{marker.name}</div>
          );
        })}
      </div>

      {props.renderTempoLane && <div className="timeline-tempo-lane"
        onPointerDown={event => event.stopPropagation()} onPointerMove={event => event.stopPropagation()} onPointerUp={event => event.stopPropagation()}
        onContextMenu={event => event.stopPropagation()}
        onDragOver={event => { event.preventDefault(); event.stopPropagation(); }}
        onDrop={event => { event.preventDefault(); event.stopPropagation(); }}>
        {props.renderTempoLane(timelineTempoViewport(view, visibleWidth, timebase))}
      </div>}

      {props.renderChordLane && <div className="timeline-chord-lane"
        style={{ top: `calc(var(--timeline-toolbar-height) + ${RULER_HEIGHT_PX + (tempoLaneOpen ? 110 : 0)}px)`, height: CHORD_LANE_HEIGHT }}
        onPointerDown={event => event.stopPropagation()} onPointerMove={event => event.stopPropagation()} onPointerUp={event => event.stopPropagation()}
        onContextMenu={event => event.stopPropagation()}
        onDragOver={event => { event.preventDefault(); event.stopPropagation(); }}
        onDrop={event => { event.preventDefault(); event.stopPropagation(); }}>
        {props.renderChordLane({ ...timelineTempoViewport(view, visibleWidth, timebase), trackAt: (x, y) => chordDropTrackAt(containerRef.current, trackLayouts, tracks, LANE_HEIGHT_PX, x, y) })}
      </div>}

      <div className="timeline-region-layer" aria-hidden="true">
        {trackLayouts.map((layout) => {
          const magicDelay = magicTrackArrival.get(layout.trackId);
          if (magicDelay === undefined) return null;
          return <div key={`magic-track-${layout.trackId}`} className="partner-magic-track-arrival"
            style={{ top: layout.top, height: layout.height, "--partner-magic-delay": `${magicDelay}ms` } as CSSProperties} />;
        })}
        {trackLayouts.flatMap(layout => {
          const regions = groupPreviews.get(layout.trackId);
          if (!regions?.length) return [];
          const track = tracks.find(track => track.track_id === layout.trackId);
          const color = resolveTrackColor(layout.trackId, props.trackColors);
          return regions.map(({ start, end }) => {
            const left = (start - view.startSample) / view.samplesPerPixel;
            const right = (end - view.startSample) / view.samplesPerPixel;
            if (right <= 0 || left >= visibleWidth) return null;
            return <div key={`${layout.trackId}:${start}`} className="timeline-region" data-group-preview={layout.trackId}
              style={{ left: Math.max(0, left), top: layout.top + CLIP_BODY_INSET_PX,
                width: Math.min(right, visibleWidth) - Math.max(0, left), height: LANE_HEIGHT_PX - 2 * CLIP_BODY_INSET_PX,
                borderColor: color }}>
              <div className="timeline-region-title" style={{ height: CLIP_TITLE_HEIGHT_PX,
                ...clipTitleColors(color, clipBodyColor(color, titlePalette, false, Boolean(track?.mute))) }}>
                <strong>{track?.name}</strong>
              </div>
            </div>;
          });
        })}
        {previewTracks.flatMap((track, trackIndex) => track.clips.map((clip) => {
        const left = (clipStartSample(clip, timebase) - view.startSample) / view.samplesPerPixel;
        const width = clipLengthSamples(clip, timebase) / view.samplesPerPixel;
        if (left + width < 0) return null;
        const muted = track.mute || (clip.muted ?? false);
        const isClipReversed = clip.reversed ?? false;
        const baseColor = resolveClipColor(clip.color, track.track_id, props.trackColors);
        const trackColor = resolveTrackColor(track.track_id, props.trackColors);
        const layout = trackLayouts[trackIndex];
        const magicDelay = magicArrival.get(clip.clip_id);
        const hint = edgeHint?.id === clip.clip_id ? edgeHint.kind : null;
        const boundaries = repeatBoundaries(clip, repeatViewport);
        const limited = hint && edgePreview?.limited && edgePreview.clip.clip_id === clip.clip_id;
        return <div key={clip.clip_id} data-clip-id={clip.clip_id} className={`timeline-region${selectedClipIds.has(clip.clip_id) ? " selected" : ""}${muted ? " muted" : ""}${magicDelay !== undefined ? " partner-magic-arrival" : ""}`}
          style={{ left: Math.max(0, left), top: (layout ? layout.top : RULER_HEIGHT_PX) + CLIP_BODY_INSET_PX, width: Math.max(8, width + Math.min(0, left)), height: LANE_HEIGHT_PX - 2 * CLIP_BODY_INSET_PX,
            "--region-track-color": trackColor, borderColor: muted ? `color-mix(in srgb, ${baseColor} 48%, transparent)` : baseColor, backgroundColor: "transparent",
            "--region-muted-saturation": MUTED_CLIP_SATURATION,
            ...(magicDelay !== undefined ? { "--partner-magic-delay": `${magicDelay}ms` } : {}) } as CSSProperties}>
            <div className="timeline-region-title" style={{ height: CLIP_TITLE_HEIGHT_PX, ...clipTitleColors(trackColor, clipBodyColor(baseColor, titlePalette, selectedClipIds.has(clip.clip_id), track.mute), undefined, muted) }}>
              <strong>{track.name}{isClipReversed ? " (R)" : ""}</strong>
              {clip.content.type === "audio" && clip.content.value.stretch?.type === "rate"
                ? <ClipStretchBadge factor={clip.content.value.stretch.value} />
                : <span>{clip.content.type.toUpperCase()}</span>}
            </div>
            {boundaries.map(at => <div key={at} className="timeline-repeat-boundary"
              style={{ left: (at - view.startSample) / view.samplesPerPixel - Math.max(0, left) - 1 }} />)}
            {limited && <div className="timeline-source-limit" style={hint === "trim-start" ? { left: 22 } : { right: 22 }}>
              {hint === "trim-start" ? (language === "ja" ? "素材の先頭" : "Source start")
                : (language === "ja" ? "素材の末尾" : "Source end")}
            </div>}
            {hint && <div className="timeline-clip-edge" data-clip-edge={hint}
              style={{ left: hint === "trim-start" ? 0 : undefined, right: hint !== "trim-start" ? 0 : undefined,
                top: hint === "trim-end" ? "50%" : 0, height: hint === "trim-start" ? "100%" : "50%" }}>
              <Icon name={hint === "loop-end" ? "rotate" : "resizeHorizontal"} size={12} />
            </div>}
          </div>;
      }))}</div>

      <div className="timeline-automation-layer" style={{ position: "absolute", top: 0, left: 0, width: "100%", height: "100%", pointerEvents: "none", zIndex: 3 }}>
        {trackLayouts.flatMap((layout) =>
          layout.lanes.map((laneLayout) => (
            <AutomationLaneView
              key={laneLayout.lane.id}
              lane={laneLayout.lane}
              trackId={layout.trackId}
              top={laneLayout.top}
              height={laneLayout.height}
              view={view}
              quantize={quantize}
              sampleRate={sampleRate}
              onApplyBatch={onApplyBatch}
              parameterMetadata={parameterMetadata}
              buildViewport={buildViewport}
            />
          ))
        )}
      </div>

      <canvas ref={overlayRef} className="timeline-overlay" style={{ position: "absolute", zIndex: 2, inset: 0, width: "100%", height: "100%", pointerEvents: "none" }} />
      {loopPixels && <div className="timeline-loop-highlight" aria-hidden="true"
        style={{ left: loopPixels.left, width: loopPixels.width,
          borderLeftWidth: loopPixels.startVisible ? 1 : 0, borderRightWidth: loopPixels.endVisible ? 1 : 0 }} />}
      {loopEnabled && loopPixels && !draggingLoop && (["start", "end"] as const).map(edge =>
        (edge === "start" ? loopPixels.startVisible : loopPixels.endVisible) && <div key={edge}
          data-loop-handle={edge} title={edge === "start" ? "Loop start" : "Loop end"}
          style={{ position: "absolute", zIndex: 7, top: 0, height: RULER_HEIGHT_PX, width: 10,
            left: (edge === "start" ? loopPixels.left : loopPixels.left + loopPixels.width) - 5,
            cursor: "ew-resize", background: "rgba(255, 165, 0, .65)" }} />
      )}
      {playheadVisible && <div
        className="timeline-playhead"
        aria-hidden="true"
        style={{ left: playheadLeft }}
      />}
      {rubberBand && <div className="timeline-rubber-band" style={{ left: Math.min(rubberBand.startX, rubberBand.x), top: Math.min(rubberBand.startY, rubberBand.y),
        width: Math.abs(rubberBand.x - rubberBand.startX), height: Math.abs(rubberBand.y - rubberBand.startY) }} />}
      {editor && createPortal(<TimelineEditPopover editor={editor}
        onCancel={() => { setEditor(null); containerRef.current?.focus(); }}
        onCommit={(value) => {
          if (editor.kind === "marker-add") {
            onApplyBatch({ label: t("cmd.addMarker"), commands: [{ kind: "add_marker", payload: { marker_id: crypto.randomUUID(), name: value ?? "", position: editor.position } }] });
          } else if (editor.kind === "marker-rename") commitMarkerRename(editor.markerId, value ?? "");
          else commitClipColor(editor.clipId, value);
          setEditor(null);
          containerRef.current?.focus();
        }} />, document.body)}
      {menu && createPortal(<div ref={menuRef} role="menu" aria-label={t("timeline.contextMenu")} className="timeline-context-menu" style={{ position: "fixed", left: menu.x, top: menu.y, maxHeight: "calc(100dvh - 16px)", overflowY: "auto", zIndex: 1000 }} onPointerDown={(event) => event.stopPropagation()} onKeyDown={event => {
        if (event.key === "Escape") {
          event.preventDefault();
          setMenu(null);
          containerRef.current?.focus();
        } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
          event.preventDefault();
          const items = Array.from(menuRef.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
          if (items.length) {
            const index = items.indexOf(document.activeElement as HTMLButtonElement);
            const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
              : event.key === "ArrowDown" ? (index + 1) % items.length : (index <= 0 ? items.length - 1 : index - 1);
            items[next].focus();
          }
        } else if (event.key === "Tab") {
          event.preventDefault();
          setMenu(null);
          containerRef.current?.focus();
        }
        event.stopPropagation();
      }}>
        {menu.clipId ? (
          <>
            <button onClick={() => { copy(); remove(); setMenu(null); }}>{t("timeline.menuCut")}</button>
            <button onClick={() => { copy(); setMenu(null); }}>{t("timeline.menuCopy")}</button>
            <button disabled={!clipboardRef.current} onClick={() => { paste(); setMenu(null); }}>{t("timeline.menuPaste")}</button>
            <button onClick={() => { duplicate(); setMenu(null); }}>{t("timeline.menuDuplicate")}</button>
            <button onClick={() => { split(); setMenu(null); }}>{t("timeline.menuSplit")}</button>
            <button onClick={() => { remove(); setMenu(null); }}>{t("timeline.menuDelete")}</button>
            <button onClick={() => { toggleMute(); setMenu(null); }}>{t("timeline.menuMute")}</button>
            <button onClick={() => { changeColor(menu.clipId!, menu.x, menu.y); setMenu(null); }}>{t("timeline.menuColor")}</button>
            <button onClick={() => { toggleReverse(menu.clipId!); setMenu(null); }}>{t("timeline.menuReverse")}</button>
            <button disabled={!quantizeRegionCommands(selectedLocated().map(item => item.clip), readQuantizePreferences()).length} onClick={() => {
              const commands = quantizeRegionCommands(selectedLocated().map(item => item.clip), readQuantizePreferences());
              if (commands.length) onApplyBatch({ label: t("cmd.quantizeMidiNotes"), commands });
              setMenu(null);
            }}>{t("piano.quantize")}</button>
            <button disabled={!createMidiJoinCommands(selectedLocated(), timebase, () => "preview")}
              title={selectedLocated().some(item => item.clip.content.type === "audio") ? t("timeline.joinAudioReason") : t("timeline.joinMidiReason")}
              onClick={() => {
                const commands = createMidiJoinCommands(selectedLocated(), timebase);
                if (commands) onApplyBatch({ label: t("timeline.menuJoin"), commands });
                setMenu(null);
              }}>{t("timeline.menuJoin")}</button>
            <button disabled={selectedLocated().some((item) => item.clip.content.type !== "audio")
              || new Set(selectedLocated().map((item) => item.track.track_id)).size !== 1}
              onClick={() => { onConsolidate(selectedLocated().map((item) => item.clip.clip_id)); setMenu(null); }}>
              {t("timeline.menuConsolidate")}
            </button>
            <button disabled={!getCrossfadeTarget()} onClick={() => {
              const target = getCrossfadeTarget();
              if (target) {
                const commands = createCrossfadeCommands(target.left, target.right, sampleRate, timebase);
                onApplyBatch({ label: t("cmd.crossfadeClips"), commands });
              }
              setMenu(null);
            }}>{t("timeline.menuCrossfade")}</button>
          </>
        ) : menu.markerId ? (
          <>
            <button onClick={() => { renameMarker(menu.markerId!, menu.x, menu.y); setMenu(null); }}>{t("timeline.menuRenameMarker")}</button>
            <button onClick={() => { deleteMarker(menu.markerId!); setMenu(null); }}>{t("timeline.menuDeleteMarker")}</button>
          </>
        ) : (
          <>
            {menu.trackId && tracks.find((track) => track.track_id === menu.trackId)?.kind === "midi" && <button onClick={() => { props.onCreateMidiClip?.(menu.trackId!, menu.sample ?? 0); setMenu(null); }}>{t("timeline.createMidiClip")}</button>}
            <button disabled={!clipboardRef.current} onClick={() => { paste(); setMenu(null); }}>{t("timeline.menuPaste")}</button>
          </>
        )}
      </div>, document.body)}
    </div>
    <div
      ref={horizontalScrollRef}
      className="timeline-scrollbar scrollbar-transient"
      role="scrollbar"
      aria-label={t("timeline.scrollAriaLabel")}
      aria-orientation="horizontal"
      aria-valuemin={0}
      aria-valuemax={Math.round(maxScroll)}
      aria-valuenow={Math.round(Math.min(view.startSample, maxScroll))}
      aria-controls="timeline-region-canvas"
      tabIndex={0}
      onKeyDown={event => {
        if (event.metaKey || event.ctrlKey) return;
        event.stopPropagation();
        const element = event.currentTarget;
        const page = element.clientWidth;
        const delta = event.key === "ArrowRight" ? page / 10 : event.key === "ArrowLeft" ? -page / 10
          : event.key === "PageDown" ? page : event.key === "PageUp" ? -page : null;
        if (delta !== null || event.key === "Home" || event.key === "End") {
          event.preventDefault();
          // The native scroll track has zero height when the overlay owns its
          // chrome. Drive the sample-domain view, not its zero scrollable width.
          const key = event.key;
          const sampleDelta = samplesFromScrollOffset(delta ?? 0);
          setView(current => ({
            ...current,
            startSample: key === "Home" ? 0 : key === "End" ? maxScroll
              : Math.max(0, Math.min(maxScroll, current.startSample + sampleDelta)),
          }));
        }
      }}
      onScroll={(event) => {
        const startSample = samplesFromScrollOffset(event.currentTarget.scrollLeft);
        setView((current) => Math.abs(current.startSample - startSample) < current.samplesPerPixel ? current : { ...current, startSample });
      }}
    >
      <div className="timeline-scrollbar-spacer" style={{ width: `${Math.max(visibleWidth, visibleWidth + scrollTrackWidth)}px` }} />
    </div>
    <div className="sr-only" role="listbox" aria-label={t("timeline.clipsAriaLabel")}>{tracks.flatMap((track) => track.clips.map((clip) =>
      <div role="option" aria-selected={selectedClipIds.has(clip.clip_id)} key={`accessible-${clip.clip_id}`}>{t("timeline.clipAriaOption", { trackName: track.name, start: clipStartSample(clip, timebase) })}</div>))}</div>
  </div>;
});

const COLOR_RE = /^#[0-9a-fA-F]{6}$/;

/** Small inline popover replacing native window.prompt for marker names and clip colors. */
function TimelineEditPopover({ editor, onCommit, onCancel }: { editor: EditorState; onCommit: (value: string | null) => void; onCancel: () => void }) {
  const { t } = useI18n();
  const ref = useRef<HTMLFormElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const isColor = editor.kind === "clip-color";
  const [value, setValue] = useState(editor.kind === "marker-rename" ? editor.initial : editor.kind === "clip-color" ? editor.initial ?? "" : "");
  const [error, setError] = useState<string | null>(null);
  const [pos, setPos] = useState({ x: editor.x, y: editor.y });
  useLayoutEffect(() => {
    const rect = ref.current?.getBoundingClientRect();
    if (!rect) return;
    setPos({ x: Math.max(8, Math.min(editor.x, window.innerWidth - rect.width - 8)), y: Math.max(8, Math.min(editor.y, window.innerHeight - rect.height - 8)) });
  }, [editor.x, editor.y]);
  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !ref.current?.contains(event.target)) onCancel();
    };
    document.addEventListener("pointerdown", dismiss, true);
    return () => document.removeEventListener("pointerdown", dismiss, true);
  }, [onCancel]);
  const title = editor.kind === "marker-add" ? t("timeline.promptMarkerName") : editor.kind === "marker-rename" ? t("timeline.promptNewMarkerName") : t("timeline.promptColor");
  const submit = (raw: string) => {
    const trimmed = raw.trim();
    if (isColor) {
      if (trimmed !== "" && !COLOR_RE.test(trimmed)) { setError(t("timeline.colorInvalid")); return; }
      onCommit(trimmed === "" ? null : trimmed.toLowerCase());
      return;
    }
    if (trimmed === "") { setError(t("timeline.markerNameRequired")); return; }
    onCommit(trimmed);
  };
  const errorId = "timeline-edit-error";
  return (
    <form ref={ref} className="timeline-edit-popover" role="dialog" aria-label={title}
      style={{ position: "fixed", left: pos.x, top: pos.y, zIndex: 1001 }}
      onPointerDown={event => event.stopPropagation()}
      onKeyDown={event => {
        event.stopPropagation();
        if (event.key === "Escape") { event.preventDefault(); onCancel(); }
      }}
      onSubmit={event => { event.preventDefault(); submit(value); }}>
      <label className="timeline-edit-label" htmlFor="timeline-edit-input">{title}</label>
      {isColor && <div className="timeline-edit-swatches" role="group" aria-label={t("timeline.colorPalette")}>
        {TRACK_COLORS.map(color => (
          <button key={color} type="button" className="timeline-edit-swatch" style={{ background: color }} aria-label={color}
            aria-pressed={value.toLowerCase() === color} onClick={() => onCommit(color)} />
        ))}
      </div>}
      <div className="timeline-edit-row">
        <input id="timeline-edit-input" ref={inputRef} value={value} spellCheck={false} autoComplete="off"
          placeholder={isColor ? "#RRGGBB" : undefined} aria-invalid={error !== null} aria-describedby={error ? errorId : undefined}
          onChange={event => { setValue(event.target.value); setError(null); }} />
        {isColor && <input type="color" aria-label={t("timeline.colorCustom")} value={COLOR_RE.test(value.trim()) ? value.trim().toLowerCase() : "#c48872"}
          onChange={event => { setValue(event.target.value); setError(null); }} />}
      </div>
      {error && <p id={errorId} className="timeline-edit-error" role="alert">{error}</p>}
      <div className="timeline-edit-actions">
        {isColor && <button type="button" onClick={() => onCommit(null)}>{t("timeline.colorClear")}</button>}
        <button type="button" onClick={onCancel}>{t("timeline.editCancel")}</button>
        <button type="submit" className="primary">{t("timeline.editOk")}</button>
      </div>
    </form>
  );
}

interface AutomationLaneViewProps {
  lane: AutomationLane;
  trackId: string;
  top: number;
  height: number;
  view: ViewState;
  quantize: (sample: number, forceOff?: boolean) => number;
  sampleRate: number;
  onApplyBatch: (batch: Batch) => void | Promise<unknown>;
  parameterMetadata: ParameterMetadata[];
  buildViewport: () => Viewport | null;
}

const AutomationLaneView = ({
  lane: sourceLane,
  trackId,
  top,
  height,
  view,
  quantize,
  sampleRate,
  onApplyBatch,
  parameterMetadata,
  buildViewport,
}: AutomationLaneViewProps) => {
  const { t } = useI18n();
  // 点を離した直後、反映が届くまでは確定後の点を重ねて表示する（編集前の位置に戻って見えない）。
  const { view: heldPoints, hold: holdPoints } = useCommitHolds(sourceLane.points);
  const lane = useMemo(() => heldPoints === sourceLane.points ? sourceLane : { ...sourceLane, points: heldPoints }, [heldPoints, sourceLane]);
  const [focusedPoint, setFocusedPoint] = useState<number | null>(null);
  const [draggedPoints, setDraggedPoints] = useState<AutomationPoint[] | null>(null);
  const [pointMenu, setPointMenu] = useState<{ index: number; expected: AutomationPoint; target: string; x: number; y: number } | null>(null);
  const [curveType, setCurveType] = useState<"linear" | "hold" | "bezier">("linear");
  const [curveTension, setCurveTension] = useState(0);
  const pointMenuRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<{ index: number; expected: AutomationPoint; target: string } | null>(null);
  const previewStartedRef = useRef(false);
  const previewRef = useRef<RealtimeParamPreview<number> | null>(null);
  const laneRef = useRef(lane);
  laneRef.current = lane;
  useEffect(() => {
    const previewLane = lane;
    const previewer = new RealtimeParamPreview<number>(async (value) => {
      await invoke("preview_automation_value", { target: previewLane.target, value, end: false });
    }, 25);
    previewRef.current = previewer;
    return () => {
      const current = dragRef.current?.expected.value ?? previewLane.points[0]?.value ?? 0;
      const laneChanged = laneRef.current.id !== previewLane.id
        || JSON.stringify(laneRef.current.target) !== JSON.stringify(previewLane.target);
      const shouldEndPreview = !laneChanged && dragRef.current !== null && previewStartedRef.current;
      if (laneChanged) {
        const shouldCancelOldTarget = dragRef.current !== null && previewStartedRef.current;
        dragRef.current = null;
        previewStartedRef.current = false;
        setDraggedPoints(null);
        if (shouldCancelOldTarget) {
          void previewer.cancel(current, async (value) => {
            await invoke("preview_automation_value", { target: previewLane.target, value, end: true });
          }).finally(() => previewer.dispose());
        } else {
          previewer.dispose();
        }
        previewRef.current = null;
        return;
      }
      dragRef.current = null;
      previewStartedRef.current = false;
      if (shouldEndPreview) {
        void previewer.cancel(current, async (value) => {
          await invoke("preview_automation_value", { target: previewLane.target, value, end: true });
        }).finally(() => previewer.dispose());
      } else {
        previewer.dispose();
      }
      previewRef.current = null;
    };
  }, [lane.id, JSON.stringify(lane.target)]);

  const { commandTarget, minimum, maximum } = automationTargetDetails(lane.target, parameterMetadata);

  const sampleToXCss = (sample: number) => {
    return (sample - view.startSample) / view.samplesPerPixel;
  };
  const xCssToSample = (x: number) => {
    return view.startSample + x * view.samplesPerPixel;
  };

  const pointToSample = (at: ClipPlacement) => {
    if (at.type === "absolute") return at.start;
    const vp = buildViewport();
    return vp ? beatTickToSample(at.start, vp) : at.start;
  };

  const valueToY = (val: number) => {
    return automationValueToY(val, minimum, maximum, height);
  };
  const yToValue = (y: number) => {
    return automationYToValue(y, minimum, maximum, height);
  };

  const handleBgClick = (e: React.MouseEvent<SVGSVGElement>) => {
    if (e.button !== 0) return;
    if (e.target !== e.currentTarget) return; // Prevent circle clicks triggering background clicks
    const rect = e.currentTarget.getBoundingClientRect();
    const clickX = e.clientX - rect.left;
    const clickY = e.clientY - rect.top;

    const sample = xCssToSample(clickX);
    const snappedSample = Math.max(0, quantize(sample, e.altKey));

    let val = yToValue(clickY);
    val = Math.max(minimum, Math.min(maximum, val));

    const vp = buildViewport();
    const at: ClipPlacement = lane.timebase === "musical"
      ? { type: "musical", start: vp ? sampleToBeatTick(snappedSample, vp) : snappedSample }
      : { type: "absolute", start: snappedSample };

    onApplyBatch({
      label: t("cmd.addAutomationPoint"),
      commands: [
        {
          kind: "add_automation_point",
          payload: {
            target: commandTarget,
            at,
            value: val,
          },
        },
      ],
    });
  };

  const pointAtPointer = (e: React.PointerEvent<SVGSVGElement>, original: AutomationPoint): AutomationPoint => {
    const rect = e.currentTarget.getBoundingClientRect();
    const sample = Math.max(0, quantize(xCssToSample(e.clientX - rect.left), e.altKey));
    const value = Math.max(minimum, Math.min(maximum, yToValue(e.clientY - rect.top)));
    const vp = buildViewport();
    const at: ClipPlacement = original.at.type === "musical"
      ? { type: "musical", start: vp ? sampleToBeatTick(sample, vp) : sample }
      : { type: "absolute", start: sample };
    return { ...original, at, value };
  };

  const cancelDrag = () => {
    const drag = dragRef.current;
    if (drag && previewStartedRef.current) void previewRef.current?.cancel(drag.expected.value, async (value) => {
      await invoke("preview_automation_value", { target: lane.target, value, end: true });
    });
    previewStartedRef.current = false;
    dragRef.current = null;
    setDraggedPoints(null);
  };
  const handlePointerMove = (e: React.PointerEvent<SVGSVGElement>) => {
    const drag = dragRef.current;
    if (drag === null) return;
    const next = [...lane.points];
    next[drag.index] = pointAtPointer(e, drag.expected);
    setDraggedPoints(next);
    previewStartedRef.current = true;
    previewRef.current?.push(next[drag.index].value);
  };
  const handlePointerUp = (e: React.PointerEvent<SVGSVGElement>) => {
    const drag = dragRef.current;
    if (drag === null) return;
    // Keep the pointer-down identity so a concurrent lane edit fails its fence.
    const { index, expected, target } = drag;
    const point = pointAtPointer(e, expected);
    if (point.at.type === expected.at.type && point.at.start === expected.at.start && point.value === expected.value) {
      cancelDrag();
      return;
    }
    dragRef.current = null;
    previewStartedRef.current = false;
    setDraggedPoints(null);
    const previewer = previewRef.current;
    // 保持はプレビュー終了の待ちより前に始める（その待ちの間も確定後の点を見せる）。
    void holdPoints(automationPoint(index, expected, point.at, point.value), async () => {
      // Keep the durable edit in this task's continuation, outside the
      // previewer's lifecycle. Unmounting the lane can retire previews, but
      // it must not discard a point the user already released.
      await previewer?.commit(async () => {});
      await invoke("preview_automation_value", { target: lane.target, value: point.value, end: true }).catch(() => undefined);
      return onApplyBatch({ label: t("cmd.moveAutomationPoint"), commands: [{
        kind: "update_automation_point",
        payload: { target, point_index: index, expected, at: point.at, value: point.value },
      }] });
    }, `automation:${index}`);
  };
  const handlePointContextMenu = (e: React.MouseEvent, index: number) => {
    e.preventDefault();
    e.stopPropagation();
    const existing = lane.points[index].curve;
    setCurveType(existing?.curve ?? "linear");
    setCurveTension(existing?.curve === "bezier" ? existing.tension : 0);
    setPointMenu({ index, expected: lane.points[index], target: commandTarget, x: e.clientX, y: e.clientY });
  };

  useEffect(() => {
    if (!pointMenu) return undefined;
    pointMenuRef.current?.focus();
    const onOutsidePointer = (event: PointerEvent) => {
      if (pointMenuRef.current && event.target instanceof Node && !pointMenuRef.current.contains(event.target)) setPointMenu(null);
    };
    document.addEventListener("pointerdown", onOutsidePointer, true);
    return () => document.removeEventListener("pointerdown", onOutsidePointer, true);
  }, [pointMenu]);

  const applyPointCurve = () => {
    if (!pointMenu) return;
    if (commandTarget !== pointMenu.target || JSON.stringify(lane.points[pointMenu.index]) !== JSON.stringify(pointMenu.expected)) {
      setPointMenu(null);
      return;
    }
    onApplyBatch({ label: t("cmd.setAutomationCurve"), commands: [{
      kind: "set_automation_curve", payload: { target: pointMenu.target, point_index: pointMenu.index,
        expected: pointMenu.expected,
        curve: curveType === "bezier" ? { curve: "bezier", tension: curveTension } : { curve: curveType } },
    }] });
    setPointMenu(null);
  };

  const pointsToDraw = draggedPoints ?? lane.points;
  const valueLabelPoint = draggedPoints && dragRef.current ? dragRef.current.index : focusedPoint;
  const pointsWithCoords = pointsToDraw.map((pt, idx) => {
    const sample = pointToSample(pt.at);
    const cx = sampleToXCss(sample);
    const cy = valueToY(pt.value);
    return { cx, cy, val: pt.value, idx, curve: pt.curve?.curve ?? "linear", tension: pt.curve?.curve === "bezier" ? pt.curve.tension : 0 };
  });

  const sortedCoords = [...pointsWithCoords].sort((a, b) => a.cx - b.cx);

  const viewport = buildViewport();
  const rightEdge = viewport ? viewport.widthPx / viewport.dpr : 0;
  const curveCoordinates = (left: typeof sortedCoords[number], right: typeof sortedCoords[number], startX: number, endX: number): { y0: number; y1: number; c1y?: number; c2y?: number } => {
    const width = right.cx - left.cx;
    if (width <= 0) return { y0: left.cy, y1: right.cy };
    const t0 = Math.max(0, Math.min(1, (startX - left.cx) / width));
    const t1 = Math.max(0, Math.min(1, (endX - left.cx) / width));
    if (left.curve === "hold") return { y0: left.cy, y1: t1 >= 1 ? right.cy : left.cy };
    if (left.curve !== "bezier") return {
      y0: left.cy + (right.cy - left.cy) * t0,
      y1: left.cy + (right.cy - left.cy) * t1,
    };
    const tension = Number.isFinite(left.tension) ? Math.max(-1, Math.min(1, left.tension)) : 0;
    const weight = Math.abs(tension);
    const startSlope = tension >= 0 ? 1 - weight : 1 + 2 * weight;
    const endSlope = tension >= 0 ? 1 + 2 * weight : 1 - weight;
    const c1 = left.cy + (right.cy - left.cy) * startSlope / 3;
    const c2 = left.cy + (right.cy - left.cy) * (1 - endSlope / 3);
    const evaluate = (t: number) => {
      const u = 1 - t;
      return u ** 3 * left.cy + 3 * u ** 2 * t * c1 + 3 * u * t ** 2 * c2 + t ** 3 * right.cy;
    };
    const derivative = (t: number) => {
      const u = 1 - t;
      return 3 * u ** 2 * (c1 - left.cy) + 6 * u * t * (c2 - c1) + 3 * t ** 2 * (right.cy - c2);
    };
    const span = t1 - t0;
    return { y0: evaluate(t0), y1: evaluate(t1), c1y: evaluate(t0) + derivative(t0) * span / 3,
      c2y: evaluate(t1) - derivative(t1) * span / 3 };
  };
  let pathD = "";
  if (sortedCoords.length > 0 && rightEdge > 0) {
    const first = sortedCoords[0];
    const leftSegment = sortedCoords.find((point, index) => index < sortedCoords.length - 1 && point.cx <= 0 && sortedCoords[index + 1].cx >= 0);
    const initialY = leftSegment
      ? curveCoordinates(leftSegment, sortedCoords[sortedCoords.indexOf(leftSegment) + 1], 0, 0).y0
      : first.cx > 0 ? first.cy : sortedCoords[sortedCoords.length - 1].cy;
    pathD = `M 0 ${initialY}`;
    if (first.cx > rightEdge) pathD += ` L ${rightEdge} ${initialY}`;
    for (let index = 0; index < sortedCoords.length - 1; index += 1) {
      const left = sortedCoords[index];
      const right = sortedCoords[index + 1];
      if (right.cx < 0 || left.cx > rightEdge) continue;
      const startX = Math.max(0, left.cx);
      const endX = Math.min(rightEdge, right.cx);
      if (endX < startX) continue;
      const curve = curveCoordinates(left, right, startX, endX);
      pathD += ` L ${startX} ${curve.y0}`;
      if (left.curve === "hold") {
        pathD += ` L ${endX} ${curve.y0}`;
        if (endX === right.cx) pathD += ` L ${endX} ${right.cy}`;
      } else if (left.curve === "bezier" && right.cx > left.cx) {
        const segmentWidth = endX - startX;
        pathD += ` C ${startX + segmentWidth / 3} ${curve.c1y} ${startX + segmentWidth * 2 / 3} ${curve.c2y} ${endX} ${curve.y1}`;
      } else {
        pathD += ` L ${endX} ${curve.y1}`;
      }
    }
    const last = sortedCoords[sortedCoords.length - 1];
    if (last.cx < rightEdge) pathD += ` L ${rightEdge} ${last.cy}`;
  }

  return (
    <div
      className="automation-lane"
      onPointerDown={event => event.stopPropagation()}
      onPointerMove={event => event.stopPropagation()}
      onPointerUp={event => event.stopPropagation()}
      onPointerCancel={event => event.stopPropagation()}
      style={{
        position: "absolute",
        top,
        left: 0,
        width: "100%",
        height,
        pointerEvents: "auto",
        background: "transparent",
      }}
    >
      <svg
        width="100%"
        height="100%"
        style={{ display: "block", overflow: "hidden", cursor: "crosshair" }}
        onClick={handleBgClick}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={cancelDrag}
        onLostPointerCapture={cancelDrag}
      >
        {pointMenu && createPortal(<div ref={pointMenuRef} className="automation-point-menu" role="menu" aria-label={t("automation.curveMenu")}
          tabIndex={-1} onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); setPointMenu(null); } }}
          onPointerDown={event => event.stopPropagation()}
          style={{ position: "fixed", left: Math.max(8, Math.min(pointMenu.x, window.innerWidth - 230)), top: Math.max(8, Math.min(pointMenu.y, window.innerHeight - 220)),
            width: 214, zIndex: 1000, background: "var(--surface-2)", border: "1px solid var(--line)", padding: 8, display: "grid", gap: 6 }}>
            <label>{t("automation.curve")} <select value={curveType} onChange={event => setCurveType(event.target.value as typeof curveType)}>
              <option value="linear">{t("automation.curveLinear")}</option><option value="hold">{t("automation.curveHold")}</option><option value="bezier">{t("automation.curveBezier")}</option></select></label>
            {curveType === "bezier" && <label>{t("automation.tension")} <input type="number" min="-1" max="1" step="0.1" value={curveTension} onChange={event => setCurveTension(Math.max(-1, Math.min(1, Number(event.target.value))))} /></label>}
            <button type="button" onClick={applyPointCurve}>{t("automation.applyCurve")}</button>
            <button type="button" onClick={() => {
              const { index, expected, target } = pointMenu;
              if (target === commandTarget && JSON.stringify(lane.points[index]) === JSON.stringify(expected)) {
                onApplyBatch({ label: t("cmd.deleteAutomationPoint"), commands: [{ kind: "delete_automation_point", payload: { target, point_index: index, expected } }] });
              }
              setPointMenu(null);
            }}>{t("automation.deletePoint")}</button>
            <button type="button" onClick={() => setPointMenu(null)}>{t("automation.cancel")}</button>
          </div>, document.body)}
        {pathD && (
          <path
            d={pathD}
            fill="none"
            stroke="var(--accent)"
            strokeWidth="2"
            style={{ pointerEvents: "none" }}
          />
        )}
        {pointsWithCoords.map((pt) => (
          <circle
            key={pt.idx}
            cx={pt.cx}
            cy={pt.cy}
            r="5"
            fill="var(--surface-1)"
            stroke="var(--accent)"
            strokeWidth="2"
            tabIndex={0}
            role="button"
            aria-label={`${t("automation.deletePoint")} · ${pt.val.toFixed(3)}`}
            style={{ cursor: "move" }}
            onFocus={() => setFocusedPoint(pt.idx)}
            onBlur={() => setFocusedPoint(null)}
            onPointerEnter={() => setFocusedPoint(pt.idx)}
            onPointerLeave={() => setFocusedPoint(null)}
            onKeyDown={(event) => {
              if (event.key !== "Delete" && event.key !== "Backspace") return;
              event.preventDefault(); event.stopPropagation();
              onApplyBatch({ label: t("cmd.deleteAutomationPoint"), commands: [{ kind: "delete_automation_point", payload: { target: commandTarget, point_index: pt.idx, expected: lane.points[pt.idx] } }] });
            }}
            onPointerDown={(e) => {
              e.stopPropagation();
              if (e.button !== 0) return;
              e.currentTarget.setPointerCapture(e.pointerId);
              dragRef.current = { index: pt.idx, expected: lane.points[pt.idx], target: commandTarget };
              setDraggedPoints(lane.points);
            }}
            onContextMenu={(e) => handlePointContextMenu(e, pt.idx)}
          >
            <title>{`Value: ${lane.target.kind === "track_pan" ? panToPercent(pt.val) : pt.val.toFixed(3)}`}</title>
          </circle>
        ))}
        {valueLabelPoint !== null && pointsWithCoords[valueLabelPoint] && <text x={Math.max(4, pointsWithCoords[valueLabelPoint].cx + 8)} y={Math.max(12, pointsWithCoords[valueLabelPoint].cy - 8)} fill="var(--text-primary)" fontSize="11" pointerEvents="none">{lane.target.kind === "track_pan" ? panToPercent(pointsWithCoords[valueLabelPoint].val) : pointsWithCoords[valueLabelPoint].val.toFixed(3)}</text>}
      </svg>
    </div>
  );
};

export function automationValueToY(val: number, minimum: number, maximum: number, height: number): number {
  const range = maximum - minimum;
  if (range === 0) return height / 2;
  const pct = Math.max(0, Math.min(1, (val - minimum) / range));
  return height - pct * height;
}

export function automationYToValue(y: number, minimum: number, maximum: number, height: number): number {
  const range = maximum - minimum;
  const pct = (height - y) / height;
  return minimum + pct * range;
}

export default Timeline;
