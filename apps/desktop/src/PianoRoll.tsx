import { chordBassPitchClass, chordName, chordPitchClasses, keyAt, keyContains, keyPrefersFlats } from "./harmony";
import { pianoRegionAtPoint, pianoRegionBounds, type PianoRegion } from "./pianoRegions";
import { Icon } from "./components/Icon";
import { velocityColor } from "./velocityColor";
import { useState, useEffect, useLayoutEffect, useId, useRef, useMemo, useCallback, useSyncExternalStore, memo } from "react";
import type { KeyboardEvent, MouseEvent, RefObject, SetStateAction } from "react";
import type { CSSProperties } from "react";
import type { Batch, ClipDetail, Harmony, MidiNote, TempoChange, MeterSegment, Command, MidiEvent, MidiEventKind } from "./types";
import { type SnapMode } from "./arrangementEditing";
import { meterPosition, nearestBarTick, sampleToBeatTick } from "./renderer";
import { useI18n } from "./i18n";
import { midiNoteMagicId, useMagicArrival, type MagicCommitSignal } from "./partnerMagic";

// Constants
export const TICKS_PER_QUARTER = 960_000;
export const DEFAULT_NOTE_LEN = 480_000; // 8分音符
export const MIN_NOTE_LEN = 60_000; // 64分音符

import { QUANTIZE_GRIDS, quantizePayload, readQuantizePreferences, saveQuantizePreferences, type QuantizeGrid, type QuantizePreferences } from "./quantizePreferences";

// Pure helper functions for coordinate conversions and snapping (exported for testing)
export function tickToX(tick: number, zoomX: number): number {
  return (tick / TICKS_PER_QUARTER) * zoomX;
}

export function xToTick(x: number, zoomX: number): number {
  return (x / zoomX) * TICKS_PER_QUARTER;
}

export function keyToY(key: number, zoomY: number): number {
  return (127 - key) * zoomY;
}

export function yToKey(y: number, zoomY: number): number {
  return 127 - Math.floor(y / zoomY);
}

export const PIANO_ZOOM_X_RANGE = { min: 50, max: 1000 } as const;
export const PIANO_ZOOM_Y_RANGE = { min: 5, max: 60 } as const;

/** Clamps a zoom value into an inclusive range. */
export function clampZoom(value: number, range: { min: number; max: number }): number {
  return Math.max(range.min, Math.min(range.max, value));
}

/**
 * Scroll offset that keeps the content under the pointer fixed while the zoom
 * changes by `ratio`. `origin` is the fixed (non-scaling) offset of the content
 * start, e.g. the sticky keyboard width on the horizontal axis.
 */
export function anchoredScrollOffset(
  scroll: number,
  pointerOffset: number,
  ratio: number,
  origin = 0,
): number {
  const contentPos = Math.max(0, scroll + pointerOffset - origin);
  return Math.max(0, contentPos * ratio + origin - pointerOffset);
}

/** Classifies what a point over a note means for the cursor: body move or right-edge resize. */
export function noteHitZone(
  note: Pick<MidiNote, "start" | "len" | "key">,
  x: number,
  y: number,
  zoomX: number,
  zoomY: number,
): "none" | "body" | "resize" {
  const noteX = tickToX(note.start, zoomX);
  const noteW = Math.max(4, tickToX(note.len, zoomX));
  const noteY = keyToY(note.key, zoomY);
  if (x < noteX || x > noteX + noteW || y < noteY || y > noteY + zoomY) return "none";
  return x >= noteX + noteW - Math.min(noteW * 0.25, 12) ? "resize" : "body";
}

export function getPianoRollInitialScrollTop(
  notes: MidiNote[],
  zoomY: number,
  clientHeight: number,
  scrollHeight: number,
): number {
  const maxScrollTop = Math.max(0, scrollHeight - clientHeight);
  const centerY = notes.length === 0
    ? keyToY(60, zoomY) + zoomY / 2
    : (() => {
        const minKey = notes.reduce((min, note) => Math.min(min, note.key), 127);
        const maxKey = notes.reduce((max, note) => Math.max(max, note.key), 0);
        const topY = keyToY(maxKey, zoomY);
        const bottomY = keyToY(minKey, zoomY) + zoomY;
        return (topY + bottomY) / 2;
      })();

  return Math.max(0, Math.min(maxScrollTop, centerY - clientHeight / 2));
}

export function createMidiNoteAtGridPosition(
  x: number,
  y: number,
  zoomX: number,
  zoomY: number,
  snapMode: SnapMode,
  useSnap: boolean,
  requestedLength: number,
  clipLength: number,
  snapper?: (tick: number) => number,
): MidiNote | null {
  const safeClipLength = Math.max(0, Math.round(clipLength));
  if (safeClipLength === 0) return null;

  const minimumLength = Math.min(MIN_NOTE_LEN, safeClipLength);
  const maximumStart = Math.max(0, safeClipLength - minimumLength);
  const start = Math.min(
    maximumStart,
    snapper ? snapper(xToTick(x, zoomX)) : snapTick(xToTick(x, zoomX), snapMode, useSnap),
  );
  const len = Math.max(
    minimumLength,
    Math.min(Math.max(minimumLength, Math.round(requestedLength)), safeClipLength - start),
  );

  return {
    start,
    len,
    key: Math.max(0, Math.min(127, yToKey(y, zoomY))),
    velocity: 96,
  };
}

export function getSnapTicks(snapMode: SnapMode): number {
  switch (snapMode) {
    case "bar":
      return TICKS_PER_QUARTER * 4;
    case "1/2":
      return TICKS_PER_QUARTER * 2;
    case "beat":
    case "1/4":
      return TICKS_PER_QUARTER;
    case "1/8":
      return TICKS_PER_QUARTER / 2;
    case "1/16":
    // The arrangement's zoom-adaptive "auto" grid maps to 1/16 notes in the
    // piano roll, the conventional default for note entry.
    case "auto":
      return TICKS_PER_QUARTER / 4;
    case "1/32":
      return TICKS_PER_QUARTER / 8;
    case "1/2t":
      return (TICKS_PER_QUARTER * 4) / 3;
    case "1/4t":
      return (TICKS_PER_QUARTER * 2) / 3;
    case "1/8t":
      return TICKS_PER_QUARTER / 3;
    case "1/16t":
      return TICKS_PER_QUARTER / 6;
    case "off":
    default:
      return 1; // 1 tick resolution
  }
}

export function snapTick(tick: number, snapMode: SnapMode, useSnap: boolean): number {
  if (!useSnap || snapMode === "off") {
    return Math.max(0, Math.round(tick));
  }
  const interval = getSnapTicks(snapMode);
  return Math.max(0, Math.round(tick / interval) * interval);
}

/** Converts the absolute transport sample into a clip-local musical position. */
export function clipRelativePlayheadTick(
  playheadSample: number,
  clip: Pick<ClipDetail, "placement">,
  viewport: Parameters<typeof sampleToBeatTick>[1],
): number {
  const projectTick = sampleToBeatTick(playheadSample, viewport);
  const startTick = clip.placement.type === "musical"
    ? clip.placement.start
    : sampleToBeatTick(clip.placement.start, viewport);
  return Math.max(0, projectTick - startTick);
}

export function midiValueToY(value: number, laneType: "pitch_bend" | "control_change" | "channel_pressure" | "program_change", height: number): number {
  const maxVal = laneType === "pitch_bend" ? 16383 : 127;
  return height - (value / maxVal) * height;
}

export function yToMidiValue(y: number, laneType: "pitch_bend" | "control_change" | "channel_pressure" | "program_change", height: number): number {
  const maxVal = laneType === "pitch_bend" ? 16383 : 127;
  const val = Math.round((1 - y / height) * maxVal);
  return Math.max(0, Math.min(maxVal, val));
}

export function isNoteSelected(note: MidiNote, selectedNotes: MidiNote[]): boolean {
  return selectedNotes.some(
    (sn) =>
      sn.start === note.start &&
      sn.len === note.len &&
      sn.key === note.key &&
      sn.velocity === note.velocity &&
      (sn.channel ?? 0) === (note.channel ?? 0)
  );
}

function noteValueKey(note: MidiNote): string {
  return `${note.start}:${note.len}:${note.key}:${note.velocity}:${note.channel ?? 0}`;
}

export function findNonCollidingPasteShift(
  pastedNotes: MidiNote[],
  existingNotes: MidiNote[],
  requestedShift: number,
  minimumShift: number,
  maximumShift: number,
  quantum: number,
): number | null {
  const lower = Math.ceil(minimumShift);
  const upper = Math.floor(maximumShift);
  if (lower > upper) return null;
  const initial = Math.max(lower, Math.min(upper, Math.round(requestedShift)));
  const existing = new Set(existingNotes.map(noteValueKey));
  const collidingShifts = new Set<number>();
  for (const pasted of pastedNotes) {
    for (const note of existingNotes) {
      if (pasted.len === note.len && pasted.key === note.key && pasted.velocity === note.velocity
        && (pasted.channel ?? 0) === (note.channel ?? 0)) {
        collidingShifts.add(note.start - pasted.start);
      }
    }
  }
  const step = Math.max(1, Math.round(quantum));
  const isFree = (shift: number) => shift >= lower && shift <= upper
    && pastedNotes.every((note) => !existing.has(noteValueKey({ ...note, start: note.start + shift })));
  if (isFree(initial)) return initial;
  // Every collision forbids one exact shift, so at most N+1 grid candidates
  // need checking before either a free destination is found or bounds run out.
  for (let distance = 1; distance <= collidingShifts.size + 1; distance++) {
    const forward = initial + distance * step;
    if (isFree(forward)) return forward;
    const backward = initial - distance * step;
    if (isFree(backward)) return backward;
  }
  return null;
}

export function getNotesInRubberband(
  notes: MidiNote[],
  startTick: number,
  endTick: number,
  minKey: number,
  maxKey: number
): MidiNote[] {
  const tMin = Math.min(startTick, endTick);
  const tMax = Math.max(startTick, endTick);
  const kMin = Math.min(minKey, maxKey);
  const kMax = Math.max(minKey, maxKey);

  return notes.filter((note) => {
    const noteStart = note.start;
    const noteEnd = note.start + note.len;
    const noteKey = note.key;

    // Horizontally overlaps
    const hOverlap = noteStart < tMax && noteEnd > tMin;
    // Vertically overlaps
    const vOverlap = noteKey >= kMin && noteKey <= kMax;

    return hOverlap && vOverlap;
  });
}

// Keyboard key color helper
export function isBlackKey(key: number): boolean {
  const noteInOctave = key % 12;
  return [1, 3, 6, 8, 10].includes(noteInOctave);
}

export function getKeyName(key: number): string {
  const noteNames = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
  const name = noteNames[key % 12];
  const octave = Math.floor(key / 12) - 1;
  return `${name}${octave}`;
}

export interface PianoRollProps {
  clip: ClipDetail;
  regions?: PianoRegion[];
  pitchBendRange?: number;
  revision?: number;
  magicCommit?: MagicCommitSignal | null;
  busy: boolean;
  onApplyBatch: (batch: Batch) => void | boolean | Promise<boolean | void>;
  playheadSample: number;
  playing: boolean;
  sampleRate: number;
  tempoBpm: number;
  tempoChanges: TempoChange[];
  meterSegments?: MeterSegment[];
  snapMode: SnapMode;
  onSnapModeChange: (mode: SnapMode) => void;
  onAudition?: (note: number, velocity?: number, clipId?: string) => void;
  auditionInstanceId?: string | null;
  /** Project key signatures and chord track, shown as scale and chord-tone guides. */
  harmony?: Harmony;
}

interface PlayheadStore { sample: number; subscribers: Set<() => void> }

function PianoPlayheadLayer({ absolute = false, clip, sampleRate, tempoBpm, tempoChanges, zoomX, playing, followPlayhead, scrollContainerRef, store }: {
  absolute?: boolean; clip: ClipDetail; sampleRate: number; tempoBpm: number; tempoChanges: TempoChange[]; zoomX: number;
  playing: boolean; followPlayhead: boolean; scrollContainerRef: RefObject<HTMLDivElement | null>;
  store: PlayheadStore;
}) {
  const subscribe = useCallback((listener: () => void) => {
    store.subscribers.add(listener);
    return () => store.subscribers.delete(listener);
  }, [store]);
  const getSnapshot = useCallback(() => store.sample, [store]);
  const sample = useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
  const ref = useRef<HTMLDivElement>(null);
  const tick = clipRelativePlayheadTick(sample, absolute ? { placement: { type: "musical", start: 0 } } : clip, {
    startSample: 0, endSample: 0, widthPx: 0, heightPx: 0, laneHeightPx: 0, trackCount: 0, dpr: 1,
    sampleRate, tempoBpm, tempoChanges,
  });
  useLayoutEffect(() => {
    if (ref.current) ref.current.style.transform = `translateX(${tickToX(tick, zoomX)}px)`;
  }, [tick, zoomX]);
  useEffect(() => {
    const container = scrollContainerRef.current;
    if (!playing || !followPlayhead || !container) return;
    const x = tickToX(tick, zoomX);
    const visibleWidth = container.clientWidth - 60;
    if (x < container.scrollLeft || x > container.scrollLeft + visibleWidth - 50) {
      container.scrollLeft = Math.max(0, x - visibleWidth / 2);
    }
  }, [tick, zoomX, playing, followPlayhead, scrollContainerRef]);
  return <div ref={ref} className="playhead-line" style={{ left: "60px", position: "absolute", top: 0, bottom: 0,
    width: "1.5px", pointerEvents: "none", zIndex: 3 }} />;
}

const PianoRollBody = memo(function PianoRollBody({
  clip: selectedClip,
  regions,
  pitchBendRange = 2,
  revision = 0,
  magicCommit,
  busy,
  onApplyBatch,
  playing,
  sampleRate,
  tempoBpm,
  tempoChanges,
  meterSegments = [],
  snapMode,
  onSnapModeChange,
  onAudition = () => undefined,
  playheadStore,
  harmony,
}: Omit<PianoRollProps, "playheadSample" | "onApplyBatch" | "onAudition" | "onSnapModeChange"> & {
  onApplyBatch: PianoRollProps["onApplyBatch"];
  onAudition: NonNullable<PianoRollProps["onAudition"]>;
  onSnapModeChange: PianoRollProps["onSnapModeChange"];
  playheadStore: PlayheadStore;
}) {
  const { t } = useI18n();

  const multiRegion = (regions?.length ?? 0) > 1;
  const [activeRegionId, setActiveRegionId] = useState(selectedClip.clip_id);
  const activeRegion = multiRegion ? regions?.find(region => region.clip.clip_id === activeRegionId) : undefined;
  const clip = activeRegion?.clip ?? selectedClip;
  const activePitchBendRange = activeRegion?.pitchBendRange ?? pitchBendRange;
  const auditionNote = (note: number, velocity?: number) => multiRegion
    ? onAudition(note, velocity, clip.clip_id) : onAudition(note, velocity);
  const pendingRegionPress = useRef<MouseEvent<HTMLDivElement> | null>(null);
  useEffect(() => { setActiveRegionId(selectedClip.clip_id); }, [selectedClip.clip_id]);
  const timebase = useMemo(() => ({ startSample: 0, endSample: 0, widthPx: 0, heightPx: 0,
    laneHeightPx: 0, trackCount: 0, dpr: 1, sampleRate, tempoBpm, tempoChanges }), [sampleRate, tempoBpm, tempoChanges]);
  const regionBounds = useMemo(() => (regions ?? []).map(region => ({ ...region, ...pianoRegionBounds(region.clip, timebase) })), [regions, timebase]);

  // Extract MIDI content
  const midiContent = clip.content.type === "midi" ? clip.content.value : null;
  const notes = midiContent?.notes ?? [];
  const localStartTick = midiContent?.local_start ?? 0;
  const noteAtEditorPosition = useCallback((note: MidiNote): MidiNote => ({
    ...note,
    start: note.start - localStartTick,
  }), [localStartTick]);
  const clipBounds = pianoRegionBounds(clip, timebase);
  const clipLen = clipBounds.end - clipBounds.start;
  const clipProjectStartTick = useMemo(() => {
    if (clip.placement.type === "musical") return clip.placement.start;
    return sampleToBeatTick(clip.placement.start, {
      startSample: 0, endSample: 0, widthPx: 0, heightPx: 0, laneHeightPx: 0,
      trackCount: 0, dpr: 1, sampleRate, tempoBpm, tempoChanges,
    });
  }, [clip.placement, sampleRate, tempoBpm, tempoChanges]);
  const activeOffset = multiRegion ? clipProjectStartTick : 0;
  const timelineOrigin = multiRegion ? 0 : clipProjectStartTick;
  // Harmony guides: the key at the clip start shades out-of-scale rows; each chord tints
  // its chord-tone rows over its own time span.
  const scaleKey = useMemo(() => keyAt(harmony, clipProjectStartTick), [harmony, clipProjectStartTick]);
  const guideChords = useMemo(() => {
    const chords = harmony?.chords ?? [];
    if (multiRegion) return chords;
    const end = clipProjectStartTick + clipLen;
    return chords.filter(chord => chord.start < end && chord.start + chord.length > clipProjectStartTick);
  }, [harmony, multiRegion, clipProjectStartTick, clipLen]);
  const snapLocalTick = useCallback((tick: number, useSnap: boolean) => {
    if (!useSnap || snapMode === "off") return Math.max(0, Math.round(tick));
    if (snapMode === "bar") {
      return Math.max(0, nearestBarTick(clipProjectStartTick + tick, meterSegments) - clipProjectStartTick);
    }
    return multiRegion ? Math.max(0, snapTick(clipProjectStartTick + tick, snapMode, true) - clipProjectStartTick) : snapTick(tick, snapMode, true);
  }, [clipProjectStartTick, meterSegments, snapMode, multiRegion]);

  // UI state
  const [zoomX, setZoomX] = useState(150); // pixels per beat (960,000 ticks)
  const [hoverKey, setHoverKey] = useState<number | null>(null);
  const [hoverZone, setHoverZone] = useState<"none" | "body" | "resize">("none");
  const [zoomY, setZoomY] = useState(18); // pixels per key (short lower panel shows ~11 rows)
  const userZoomYRef = useRef(18);
  const setManualZoomY = useCallback((next: number) => {
    userZoomYRef.current = next;
    setZoomY(next);
  }, []);
  const selectionCommitEpochRef = useRef(0);
  const [selectedNotes, setSelectedNotesState] = useState<MidiNote[]>([]);
  const setSelectedNotes = useCallback((next: SetStateAction<MidiNote[]>) => {
    selectionCommitEpochRef.current += 1;
    setSelectedNotesState(next);
  }, []);
  const [pasteFeedback, setPasteFeedback] = useState<string | null>(null);
  const [lastNoteLen, setLastNoteLen] = useState(DEFAULT_NOTE_LEN);
  const [followPlayhead, setFollowPlayhead] = useState(true);
  const [quantizePreferences, setQuantizePreferences] = useState(readQuantizePreferences);
  const updateQuantizePreferences = (next: QuantizePreferences) => {
    setQuantizePreferences(next);
    saveQuantizePreferences(next);
  };
  const [toolMode, setToolMode] = useState<"select" | "draw">("draw");
  const [velocityOpen, setVelocityOpen] = useState(false);
  const [controllersOpen, setControllersOpen] = useState(false);
  const laneId = useId();

  // Mouse editing states
  const [editMode, setEditMode] = useState<"idle" | "move" | "resize" | "draw" | "rubberband" | "velocity" | "cc_move">("idle");
  const [dragStartTick, setDragStartTick] = useState(0);
  const [dragStartKey, setDragStartKey] = useState(0);
  const [dragCurrentTick, setDragCurrentTick] = useState(0);
  const [dragCurrentKey, setDragCurrentKey] = useState(0);
  const [draggedNotes, setDraggedNotes] = useState<MidiNote[] | null>(null);

  // Velocity lane drag state
  const [velocityDragVal, setVelocityDragVal] = useState<number | null>(null);
  const velocityDragBaseRef = useRef<{ y: number; values: Map<string, number> } | null>(null);
  let velocityDragPeak = 0;
  for (const value of velocityDragBaseRef.current?.values.values() ?? []) {
    velocityDragPeak = Math.max(velocityDragPeak, value);
  }

  // CC/PB Lane states
  const [laneType, setLaneType] = useState<"pitch_bend" | "control_change" | "channel_pressure" | "program_change">("pitch_bend");
  const [midiChannel, setMidiChannel] = useState(0);
  const [ccNumber, setCcNumber] = useState<number>(1);
  const [selectedEventIndices, setSelectedEventIndices] = useState<number[]>([]);
  const [eventValueDraft, setEventValueDraft] = useState<string | null>(null);
  const cancelEventValueEditRef = useRef(false);
  const eventSelectionSourceRef = useRef(midiContent?.events);
  const pendingEventSelectionCommitRef = useRef<{
    clipId: string;
    index: number;
    baseline: MidiEvent[];
    expected: MidiEvent;
  } | null>(null);
  const [draggedEvents, setDraggedEvents] = useState<{ [index: number]: { at: number; value: number } } | null>(null);
  const [ccDragStartIndex, setCcDragStartIndex] = useState<number | null>(null);

  // Rubberband selection coordinates
  const [rubberbandStart, setRubberbandStart] = useState<{ x: number; y: number } | null>(null);
  const [rubberbandCurrent, setRubberbandCurrent] = useState<{ x: number; y: number } | null>(null);

  const selectionClipIdRef = useRef(clip.clip_id);
  useLayoutEffect(() => {
    if (selectionClipIdRef.current === clip.clip_id) return;
    selectionClipIdRef.current = clip.clip_id;
    selectionCommitEpochRef.current += 1;
  }, [clip.clip_id]);

  // Ref for scroll container
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const [visibleArea, setVisibleArea] = useState({ left: 0, top: 0, width: 0, height: 0 });
  const refreshVisibleArea = useCallback(() => {
    const scroller = scrollContainerRef.current;
    if (!scroller) return;
    const next = { left: scroller.scrollLeft, top: scroller.scrollTop, width: scroller.clientWidth, height: scroller.clientHeight };
    setVisibleArea((current) => current.left === next.left && current.top === next.top
      && current.width === next.width && current.height === next.height ? current : next);
  }, []);
  const pasteTickRef = useRef(0);
  const clipboardRef = useRef<{ notes?: MidiNote[]; events?: MidiEvent[]; origin: number } | null>(null);
  const velocityContainerRef = useRef<HTMLDivElement>(null);
  const ccTimelineContainerRef = useRef<HTMLDivElement>(null);
  const lastAutoScrolledClipIdRef = useRef<string | null>(null);
  const lastAutoScrolledHeightRef = useRef(0);
  const lastAutoScrollTopRef = useRef(0);
  const manuallyScrolledClipIdRef = useRef<string | null>(null);
  useLayoutEffect(() => {
    const left = scrollContainerRef.current?.scrollLeft ?? 0;
    if (velocityOpen && velocityContainerRef.current) velocityContainerRef.current.scrollLeft = left;
    if (controllersOpen && ccTimelineContainerRef.current) ccTimelineContainerRef.current.scrollLeft = left;
  }, [velocityOpen, controllersOpen]);

  useLayoutEffect(() => {
    const scroller = scrollContainerRef.current;
    if (!scroller) return undefined;
    refreshVisibleArea();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(refreshVisibleArea);
    observer?.observe(scroller);
    window.addEventListener("resize", refreshVisibleArea);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", refreshVisibleArea);
    };
  }, [refreshVisibleArea]);

  useLayoutEffect(() => {
    pendingEventSelectionCommitRef.current = null;
    setSelectedNotes([]);
    setSelectedEventIndices([]);
    setDraggedNotes(null);
    setDraggedEvents(null);
    setEditMode("idle");
  }, [clip.clip_id]);

  useEffect(() => {
    setSelectedNotes((previous) =>
      previous.filter((selected) => notes.some((note) => isNoteSelected(selected, [note]))),
    );
  }, [notes, midiContent?.events]);

  useEffect(() => {
    const previousEvents = eventSelectionSourceRef.current;
    const nextEvents = midiContent?.events;
    if (previousEvents === nextEvents) return;
    eventSelectionSourceRef.current = midiContent?.events;
    if (previousEvents?.length === nextEvents?.length
      && previousEvents?.every((event, index) => JSON.stringify(event) === JSON.stringify(nextEvents?.[index]))) return;
    const pending = pendingEventSelectionCommitRef.current;
    pendingEventSelectionCommitRef.current = null;
    if (pending && pending.clipId === clip.clip_id && nextEvents
      && nextEvents.length === pending.baseline.length
      && JSON.stringify(nextEvents[pending.index]) === JSON.stringify(pending.expected)
      && pending.baseline.every((event, index) => index === pending.index
        || JSON.stringify(event) === JSON.stringify(nextEvents[index]))) {
      return;
    }
    setSelectedEventIndices([]);
  }, [clip.clip_id, midiContent?.events]);

  // Total ticks to render (clip length or max note end, at least 4 bars)
  const totalTicks = useMemo(() => {
    const maxNoteEnd = notes.reduce((max, n) => Math.max(max, n.start - localStartTick + n.len), 0);
    return Math.max(clipLen, maxNoteEnd, ...(multiRegion ? regionBounds.map(region => region.end) : []), TICKS_PER_QUARTER * 16);
  }, [clipLen, localStartTick, notes, multiRegion, regionBounds]);

  const openedTimelineRef = useRef<{ key: string; multi: boolean } | null>(null);
  const timelineKey = multiRegion ? regionBounds.map(region => region.clip.clip_id).join(":") : clip.clip_id;
  const autoScrollId = multiRegion ? timelineKey : clip.clip_id;
  useLayoutEffect(() => {
    const previous = openedTimelineRef.current;
    if (previous?.key === timelineKey && previous.multi === multiRegion) return;
    openedTimelineRef.current = { key: timelineKey, multi: multiRegion };
    if ((multiRegion || previous?.multi) && scrollContainerRef.current) {
      scrollContainerRef.current.scrollLeft = multiRegion ? tickToX(Math.min(...regionBounds.map(region => region.start)), zoomX) : 0;
      refreshVisibleArea();
    }
  }, [timelineKey, multiRegion, regionBounds, zoomX, refreshVisibleArea]);

  // Sync horizontal scrolling of velocity lane with the grid
  const handleScroll = useCallback(() => {
    if (scrollContainerRef.current) {
      const scrollLeft = scrollContainerRef.current.scrollLeft;
      const scroller = scrollContainerRef.current;
      const isRecordedAutoScroll = lastAutoScrolledClipIdRef.current === autoScrollId
        && Math.abs(scroller.scrollTop - lastAutoScrollTopRef.current) < 1;
      if (!isRecordedAutoScroll && (scroller.scrollTop > 0 || lastAutoScrolledClipIdRef.current === autoScrollId)) {
        manuallyScrolledClipIdRef.current = autoScrollId;
      }
      refreshVisibleArea();
      if (velocityOpen && velocityContainerRef.current) {
        velocityContainerRef.current.scrollLeft = scrollLeft;
      }
      if (controllersOpen && ccTimelineContainerRef.current) {
        ccTimelineContainerRef.current.scrollLeft = scrollLeft;
      }
    }
  }, [autoScrollId, velocityOpen, controllersOpen, refreshVisibleArea]);

  const handleCcScroll = useCallback(() => {
    if (controllersOpen && ccTimelineContainerRef.current) {
      const scrollLeft = ccTimelineContainerRef.current.scrollLeft;
      if (scrollContainerRef.current) {
        scrollContainerRef.current.scrollLeft = scrollLeft;
      }
      if (velocityOpen && velocityContainerRef.current) {
        velocityContainerRef.current.scrollLeft = scrollLeft;
      }
    }
  }, [velocityOpen, controllersOpen]);

  const activeEvents = useMemo(() => {
    const allEvents = midiContent?.events ?? [];
    return allEvents
      .map((ev, index) => ({ ev, index }))
      .filter(({ ev }) => {
        if ((ev.channel ?? 0) !== midiChannel) return false;
        if (laneType === "pitch_bend") {
          return ev.kind.kind === "pitch_bend";
        } else if (laneType === "control_change") {
          return ev.kind.kind === "control_change" && ev.kind.controller === ccNumber;
        } else if (laneType === "channel_pressure") {
          return ev.kind.kind === "channel_pressure";
        }
        return laneType === "program_change" && ev.kind.kind === "program_change";
      });
  }, [midiContent?.events, laneType, ccNumber, midiChannel]);

  const getEventValue = useCallback((kind: MidiEventKind): number => {
    return kind.kind === "program_change" ? kind.program : kind.value;
  }, []);

  const [ccLaneHeight, setCcLaneHeight] = useState(52);
  useLayoutEffect(() => {
    if (!controllersOpen) return undefined;
    const chart = ccTimelineContainerRef.current;
    if (!chart) return undefined;
    const updateHeight = () => {
      const height = chart.clientHeight;
      if (height > 0) setCcLaneHeight((current) => current === height ? current : height);
    };
    updateHeight();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(updateHeight);
    observer?.observe(chart);
    window.addEventListener("resize", updateHeight);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", updateHeight);
    };
  }, [controllersOpen]);

  const eventToY = useCallback((value: number): number => {
    return midiValueToY(value, laneType, ccLaneHeight);
  }, [laneType, ccLaneHeight]);

  const yToEventValue = useCallback((y: number): number => {
    return yToMidiValue(y, laneType, ccLaneHeight);
  }, [laneType, ccLaneHeight]);

  const selectedActiveEvent = activeEvents.find(({ index }) => selectedEventIndices.includes(index));
  const selectedEventValue = selectedActiveEvent ? getEventValue(selectedActiveEvent.ev.kind) : null;
  const selectedEventSelectionKey = selectedActiveEvent
    ? `${selectedActiveEvent.index}:${selectedActiveEvent.ev.at}:${JSON.stringify(selectedActiveEvent.ev.kind)}`
    : null;
  useEffect(() => {
    setEventValueDraft(selectedEventValue === null ? null : String(selectedEventValue));
  }, [selectedEventSelectionKey]);

  const commitEventValueDraft = (index: number, event: MidiEvent, draft: string) => {
    if (busy) return;
    const value = Number(draft);
    const max = event.kind.kind === "pitch_bend" ? 16_383 : 127;
    const previousValue = getEventValue(event.kind);
    if (!Number.isInteger(value) || value < 0 || value > max || value === previousValue) {
      setEventValueDraft(String(previousValue));
      return;
    }
    const kind: MidiEventKind = event.kind.kind === "program_change"
      ? { ...event.kind, program: value }
      : { ...event.kind, value };
    const pending = {
      clipId: clip.clip_id,
      index,
      baseline: [...(midiContent?.events ?? [])],
      expected: { ...event, kind },
    };
    pendingEventSelectionCommitRef.current = pending;
    try {
      void Promise.resolve(onApplyBatch({
        label: t("cmd.editMidiEvent"),
        commands: [{ kind: "set_midi_event_value", payload: { clip: clip.clip_id, index, value } }],
      })).then((applied) => {
        if (applied === false && pendingEventSelectionCommitRef.current === pending) {
          pendingEventSelectionCommitRef.current = null;
          setEventValueDraft(String(previousValue));
        }
      }).catch(() => {
        if (pendingEventSelectionCommitRef.current === pending) pendingEventSelectionCommitRef.current = null;
        setEventValueDraft(String(previousValue));
      });
    } catch {
      pendingEventSelectionCommitRef.current = null;
      setEventValueDraft(String(previousValue));
    }
  };

  const findEventAt = useCallback((x: number, y: number): number | null => {
    const clickTick = xToTick(x, zoomX);
    const clickVal = yToEventValue(y);

    const thresholdPx = 8;

    let closestIndex: number | null = null;
    let minDistance = Infinity;

    activeEvents.forEach(({ ev, index }) => {
      const val = getEventValue(ev.kind);
      const distTick = Math.abs(ev.at - localStartTick - clickTick);
      const distPx = Math.sqrt(
        Math.pow(tickToX(distTick, zoomX), 2) +
        Math.pow(eventToY(val) - y, 2)
      );

      if (distPx < thresholdPx * 2 && distPx < minDistance) {
        minDistance = distPx;
        closestIndex = index;
      }
    });

    return closestIndex;
  }, [activeEvents, zoomX, yToEventValue, eventToY, getEventValue, localStartTick]);


  const autoScrollNotes = useMemo(() => multiRegion
    ? regionBounds.flatMap(region => region.clip.content.type === "midi" ? region.clip.content.value.notes : [])
    : notes, [multiRegion, regionBounds, notes]);
  // Scroll to the opened note range once, without fighting later user scrolls.
  useEffect(() => {
    if (scrollContainerRef.current) {
      const container = scrollContainerRef.current;
      if (lastAutoScrolledClipIdRef.current === autoScrollId
        && lastAutoScrolledHeightRef.current === container.clientHeight) return;
      if (manuallyScrolledClipIdRef.current === autoScrollId) {
        lastAutoScrolledClipIdRef.current = autoScrollId;
        return;
      }
      // Before the panel has been laid out there is nothing to centre on; retry
      // on the next render rather than marking the clip as already scrolled.
      if (container.clientHeight === 0) return;
      const minKey = autoScrollNotes.length ? autoScrollNotes.reduce((min, note) => Math.min(min, note.key), 127) : null;
      const maxKey = autoScrollNotes.length ? autoScrollNotes.reduce((max, note) => Math.max(max, note.key), 0) : null;
      const noteSpan = minKey === null || maxKey === null ? 0 : maxKey - minKey + 1;
      const fitTarget = noteSpan > 0 ? container.clientHeight / (noteSpan + 4) : userZoomYRef.current;
      const fitZoomY = noteSpan > 0 && fitTarget >= PIANO_ZOOM_Y_RANGE.min
        ? Math.min(userZoomYRef.current, fitTarget)
        : userZoomYRef.current;
      if (Math.abs(fitZoomY - zoomY) > 0.1) {
        setZoomY(fitZoomY);
        return;
      }
      container.scrollTop = getPianoRollInitialScrollTop(
        autoScrollNotes,
        zoomY,
        container.clientHeight,
        container.scrollHeight,
      );
      refreshVisibleArea();
      lastAutoScrolledClipIdRef.current = autoScrollId;
      lastAutoScrolledHeightRef.current = container.clientHeight;
      lastAutoScrollTopRef.current = container.scrollTop;
    }
  }, [autoScrollId, autoScrollNotes, zoomY, visibleArea.height, refreshVisibleArea]);

  // Wheel: Ctrl/Cmd zooms horizontally (+Alt vertically) anchored at the pointer,
  // Shift scrolls sideways. Needs a non-passive native listener to prevent page zoom.
  const zoomRef = useRef({ x: zoomX, y: zoomY });
  zoomRef.current = { x: zoomX, y: zoomY };
  const pendingScrollRef = useRef<{ left?: number; top?: number } | null>(null);
  useEffect(() => {
    const container = scrollContainerRef.current;
    if (!container) return;
    const onWheel = (event: WheelEvent) => {
      if (event.ctrlKey || event.metaKey) {
        event.preventDefault();
        const rect = container.getBoundingClientRect();
        const factor = Math.exp(-event.deltaY * 0.0025);
        if (event.altKey) {
          const previous = zoomRef.current.y;
          const next = clampZoom(previous * factor, PIANO_ZOOM_Y_RANGE);
          if (next === previous) return;
          pendingScrollRef.current = {
            top: anchoredScrollOffset(container.scrollTop, event.clientY - rect.top, next / previous),
          };
          setManualZoomY(next);
        } else {
          const previous = zoomRef.current.x;
          const next = clampZoom(previous * factor, PIANO_ZOOM_X_RANGE);
          if (next === previous) return;
          pendingScrollRef.current = {
            left: anchoredScrollOffset(container.scrollLeft, event.clientX - rect.left, next / previous, 60),
          };
          setZoomX(next);
        }
      } else if (event.shiftKey && event.deltaX === 0 && event.deltaY !== 0) {
        event.preventDefault();
        container.scrollLeft += event.deltaY;
      }
    };
    container.addEventListener("wheel", onWheel, { passive: false });
    return () => container.removeEventListener("wheel", onWheel);
  }, []);
  useLayoutEffect(() => {
    const pending = pendingScrollRef.current;
    const container = scrollContainerRef.current;
    if (!pending || !container) return;
    pendingScrollRef.current = null;
    if (pending.left !== undefined) container.scrollLeft = pending.left;
    if (pending.top !== undefined) container.scrollTop = pending.top;
  }, [zoomX, zoomY]);

  const handleQuantize = useCallback(() => {
    if (selectedNotes.length === 0) return;
    onApplyBatch({
      label: t("cmd.quantizeMidiNotes"),
      commands: [
        {
          kind: "quantize_notes",
          payload: {
            clip_id: clip.clip_id,
            note_ids: selectedNotes,
            ...quantizePayload(quantizePreferences),
          },
        },
      ],
    });
  }, [selectedNotes, quantizePreferences, onApplyBatch, clip.clip_id]);

  // Keyboard Shortcuts handler
  const handleKeyDown = useCallback(
    (e: KeyboardEvent<HTMLDivElement>) => {
      if (e.defaultPrevented) return;
      if (e.nativeEvent.isComposing) return;
      const target = e.target as HTMLElement | null;
      if (target?.matches("input:not([type='range']), textarea, select, [contenteditable='true']")) return;
      if (!e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey && (e.key.toLowerCase() === "d" || e.key.toLowerCase() === "v")) {
        e.preventDefault();
        e.stopPropagation();
        setToolMode(e.key.toLowerCase() === "d" ? "draw" : "select");
        return;
      }
      const isTimelineEditShortcut = e.key === "Delete" || e.key === "Backspace"
        || ((e.metaKey || e.ctrlKey) && ["d", "e"].includes(e.key.toLowerCase()));
      if (busy || !midiContent) {
        if (isTimelineEditShortcut) {
          e.preventDefault();
          e.stopPropagation();
        }
        return;
      }

      if (!e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "q") {
        e.preventDefault();
        e.stopPropagation();
        handleQuantize();
        return;
      }

      const step = getSnapTicks(snapMode);
      if ((e.metaKey || e.ctrlKey) && ["c", "x", "v"].includes(e.key.toLowerCase())) {
        e.preventDefault();
        e.stopPropagation();
        const action = e.key.toLowerCase();
        if (action === "c" || action === "x") {
          const copiedEvents = selectedEventIndices.length ? selectedEventIndices.map((index) => midiContent.events?.[index]).filter((event): event is MidiEvent => Boolean(event)).map((event) => ({ ...event, at: event.at - localStartTick, kind: { ...event.kind } })) : undefined;
          const editorNotes = selectedNotes.map(noteAtEditorPosition);
          const positions = [...editorNotes.map((note) => note.start), ...(copiedEvents ?? []).map((event) => event.at)];
          clipboardRef.current = {
            notes: editorNotes.length ? editorNotes : undefined,
            events: copiedEvents,
            origin: positions.length ? Math.min(...positions) : 0,
          };
          if (action === "x") {
            const commands: Command[] = [];
            if (selectedNotes.length) commands.push({ kind: "delete_notes", payload: { clip: clip.clip_id, notes: selectedNotes } });
            if (selectedEventIndices.length) commands.push({ kind: "delete_midi_events", payload: { clip: clip.clip_id, indices: selectedEventIndices } });
            if (commands.length) {
              const originClipId = clip.clip_id;
              const operationEpoch = ++selectionCommitEpochRef.current;
              const label = selectedNotes.length === 0 ? t("cmd.deleteMidiEvents") : t("cmd.deleteMidiNotes");
              void Promise.resolve(onApplyBatch({ label, commands })).then((applied) => {
                if (applied !== false && selectionClipIdRef.current === originClipId
                  && selectionCommitEpochRef.current === operationEpoch) {
                  setSelectedNotes([]);
                  setSelectedEventIndices([]);
                }
              }, () => undefined);
            }
          }
        } else if (clipboardRef.current) {
          const clipboard = clipboardRef.current;
          setPasteFeedback(null);
          const commands: Command[] = [];
          const endPositions = [
            ...(clipboard.notes ?? []).map((note) => note.start + note.len),
            ...(clipboard.events ?? []).map((event) => event.at + 1),
          ];
          const maxEnd = endPositions.length ? Math.max(...endPositions) : clipboard.origin;
          const minShift = -clipboard.origin;
          const maxShift = clipLen - maxEnd;
          let pastedNotes: MidiNote[] | undefined;
          if (maxShift >= minShift) {
            const requestedShift = pasteTickRef.current - clipboard.origin;
            const shift = clipboard.notes?.length
              ? findNonCollidingPasteShift(clipboard.notes, notes.map(noteAtEditorPosition), requestedShift, minShift, maxShift,
                snapMode === "off" ? DEFAULT_NOTE_LEN : getSnapTicks(snapMode))
              : Math.max(minShift, Math.min(maxShift, requestedShift));
            if (shift === null) {
              setPasteFeedback(t("piano.pasteNoRoom"));
              return;
            }
            if (clipboard.notes?.length) {
              const notes = clipboard.notes.map((note) => ({ ...note, start: note.start + shift + localStartTick }));
              commands.push({ kind: "add_notes", payload: { clip: clip.clip_id, notes } });
              pastedNotes = notes;
            }
            if (clipboard.events?.length) {
              const events = clipboard.events.map((event) => ({ ...event, at: event.at + shift + localStartTick, kind: { ...event.kind } }));
              commands.push({ kind: "add_midi_events", payload: { clip: clip.clip_id, events } });
            }
          } else {
            setPasteFeedback(t("piano.pasteNoRoom"));
          }
          if (commands.length) {
            const originClipId = clip.clip_id;
            const operationEpoch = ++selectionCommitEpochRef.current;
            void Promise.resolve(onApplyBatch({ label: t("cmd.pasteMidiData"), commands })).then((applied) => {
              if (applied !== false && pastedNotes && selectionClipIdRef.current === originClipId
                && selectionCommitEpochRef.current === operationEpoch) setSelectedNotes(pastedNotes);
            }, () => undefined);
          }
        }
        return;
      }

      if (e.key === "Delete" || e.key === "Backspace") {
        e.preventDefault();
        e.stopPropagation();
        if (selectedNotes.length > 0) {
          onApplyBatch({
            label: t("cmd.deleteMidiNotes"),
            commands: [
              {
                kind: "delete_notes",
                payload: { clip: clip.clip_id, notes: selectedNotes },
              },
            ],
          });
          setSelectedNotes([]);
        } else if (selectedEventIndices.length > 0) {
          onApplyBatch({
            label: t("cmd.deleteMidiEvents"),
            commands: [
              {
                kind: "delete_midi_events",
                payload: { clip: clip.clip_id, indices: selectedEventIndices },
              },
            ],
          });
          setSelectedEventIndices([]);
        }
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "a") {
        e.preventDefault();
        e.stopPropagation();
        setSelectedNotes([...notes]);
        setSelectedEventIndices([]);
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "d") {
        e.preventDefault();
        e.stopPropagation();
        if (selectedNotes.length > 0) {
          // Duplicate: shift notes by their total span or snap interval
          const starts = selectedNotes.map((n) => n.start - localStartTick);
          const ends = selectedNotes.map((n) => n.start - localStartTick + n.len);
          const minStart = Math.min(...starts);
          const maxEnd = Math.max(...ends);
          const span = maxEnd - minStart;
          const shift = span > 0 ? span : step;

          const duplicated: MidiNote[] = selectedNotes
            .map((n) => ({ ...n, start: n.start + shift }))
            .filter((n) => n.start - localStartTick + n.len <= clipLen);

          if (duplicated.length > 0) {
            onApplyBatch({
              label: t("cmd.duplicateMidiNotes"),
              commands: [
                {
                  kind: "add_notes",
                  payload: { clip: clip.clip_id, notes: duplicated },
                },
              ],
            });
            setSelectedNotes(duplicated);
          }
        }
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "e") {
        // Cmd/Ctrl+E belongs to the timeline, so keep it from escaping this editor.
        e.preventDefault();
        e.stopPropagation();
      } else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
        e.preventDefault();
        e.stopPropagation();
        if (selectedNotes.length > 0) {
          const diff = e.key === "ArrowUp" ? (e.shiftKey ? 12 : 1) : e.shiftKey ? -12 : -1;
          // Transpose command
          onApplyBatch({
            label: t("cmd.transposeMidiNotes"),
            commands: [
              {
                kind: "transpose_notes",
                payload: { clip_id: clip.clip_id, note_ids: selectedNotes, semitones: diff },
              },
            ],
          });
          // Update local selection state
          setSelectedNotes((prev) =>
            prev.map((n) => ({ ...n, key: Math.max(0, Math.min(127, n.key + diff)) }))
          );
        }
      } else if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
        e.preventDefault();
        e.stopPropagation();
        if (selectedNotes.length > 0) {
          const diff = e.key === "ArrowRight" ? step : -step;
          const movedNotes = selectedNotes.map((note) => ({
            ...note,
            start: Math.max(localStartTick, Math.min(localStartTick + clipLen - note.len, note.start + diff)),
          }));
          const ordered = selectedNotes
            .map((note, index) => ({ note, moved: movedNotes[index] }))
            .sort((left, right) => diff > 0
              ? right.note.start - left.note.start
              : left.note.start - right.note.start);
          const commands: Command[] = ordered
            .filter(({ note, moved }) => moved.start !== note.start)
            .map(({ note, moved }) => ({
              kind: "move_notes",
              payload: {
                clip: clip.clip_id,
                from: [note],
                start: moved.start,
              },
            }));

          if (commands.length > 0) {
            onApplyBatch({ label: t("cmd.moveMidiNotes"), commands });
            setSelectedNotes(movedNotes);
          }
        }
      } else if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setSelectedNotes([]);
        setSelectedEventIndices([]);
        setEditMode("idle");
        setDraggedNotes(null);
      }
    },
    [selectedNotes, selectedEventIndices, clip.clip_id, clipLen, localStartTick, noteAtEditorPosition, busy, midiContent, notes, snapMode, onApplyBatch, handleQuantize]
  );

  // Mouse handlers for Note Grid
  const getMouseCoords = (e: MouseEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left + e.currentTarget.scrollLeft - tickToX(activeOffset, zoomX);
    const y = e.clientY - rect.top + e.currentTarget.scrollTop;
    return { x, y };
  };

  const findNoteAtPoint = (x: number, y: number): MidiNote | null => {
    for (const note of notes) {
      const noteX = tickToX(note.start - localStartTick, zoomX);
      const noteW = Math.max(4, tickToX(note.len, zoomX));
      const noteY = keyToY(note.key, zoomY);
      if (x >= noteX && x <= noteX + noteW && y >= noteY && y <= noteY + zoomY) {
        return note;
      }
    }
    return null;
  };

  const addNoteAtPoint = (x: number, y: number, useSnap: boolean) => {
    if (multiRegion && (xToTick(x, zoomX) < 0 || xToTick(x, zoomX) >= clipLen)) return;
    const newNote = createMidiNoteAtGridPosition(
      x,
      y,
      zoomX,
      zoomY,
      snapMode,
      useSnap,
      lastNoteLen,
      clipLen,
      (tick) => snapLocalTick(tick, useSnap),
    );
    if (!newNote) return;
    newNote.channel = midiChannel;
    const sourceNote = { ...newNote, start: newNote.start + localStartTick };

    onApplyBatch({
      label: t("cmd.addMidiNote"),
      commands: [
        {
          kind: "add_notes",
          payload: { clip: clip.clip_id, notes: [sourceNote] },
        },
      ],
    });
    setSelectedNotes([sourceNote]);
    setSelectedEventIndices([]);
  };

  const handleGridMouseDown = (e: MouseEvent<HTMLDivElement>) => {
    if (busy || !midiContent || e.button !== 0) return;

    // Focus container to capture key events
    scrollContainerRef.current?.focus();

    const { x, y } = getMouseCoords(e);
    const tick = xToTick(x, zoomX);
    if (multiRegion && (tick < 0 || tick >= clipLen)) return;
    pasteTickRef.current = snapLocalTick(tick, !e.altKey);
    const key = yToKey(y, zoomY);

    // Check if clicked on a note
    let clickedNote: MidiNote | null = null;
    let isResizeZone = false;

    for (const note of notes) {
      const noteX = tickToX(note.start - localStartTick, zoomX);
      const noteW = tickToX(note.len, zoomX);
      const noteY = keyToY(note.key, zoomY);
      const noteH = zoomY;

      if (x >= noteX && x <= noteX + noteW && y >= noteY && y <= noteY + noteH) {
        clickedNote = note;
        // Right edge (last 15% of note width or 10px) is resize handle
        const resizeThreshold = Math.min(noteW * 0.25, 12);
        if (x >= noteX + noteW - resizeThreshold) {
          isResizeZone = true;
        }
        break;
      }
    }

    const useSnap = !e.altKey;
    const snTick = snapLocalTick(tick, useSnap);

    if (clickedNote) {
      if (isResizeZone) {
        setEditMode("resize");
        setDragStartTick(snTick);
        setSelectedNotes((prev) => {
          if (isNoteSelected(clickedNote!, prev)) return prev;
          return [clickedNote!];
        });
      } else {
        setEditMode("move");
        setDragStartTick(snTick);
        setDragStartKey(key);
        setDragCurrentTick(snTick);
        setDragCurrentKey(key);

        setSelectedNotes((prev) => {
          if (e.shiftKey) {
            if (isNoteSelected(clickedNote!, prev)) {
              return prev.filter((n) => n !== clickedNote);
            }
            return [...prev, clickedNote!];
          } else {
            if (isNoteSelected(clickedNote!, prev)) return prev;
            return [clickedNote!];
          }
        });
      }
    } else {
      // Drawing starts on press and can set the note length with a drag.
      // Select mode keeps single-click rubberband selection.
      if (toolMode === "draw") {
        if (e.detail >= 2) return;
        const note = createMidiNoteAtGridPosition(
          x, y, zoomX, zoomY, snapMode, useSnap, lastNoteLen, clipLen,
          (value) => snapLocalTick(value, useSnap),
        );
        if (note) {
          note.channel = midiChannel;
          setEditMode("draw");
          setDragStartTick(note.start);
          setDragStartKey(note.key);
          setDraggedNotes([{ ...note, start: note.start + localStartTick }]);
          setSelectedEventIndices([]);
        }
      } else if (e.detail === 1) {
        // Start rubberband selection
        setEditMode("rubberband");
        const clientRect = e.currentTarget.getBoundingClientRect();
        const startX = e.clientX - clientRect.left - tickToX(activeOffset, zoomX);
        const startY = e.clientY - clientRect.top;
        setRubberbandStart({ x: startX, y: startY });
        setRubberbandCurrent({ x: startX, y: startY });
        if (!e.shiftKey) {
          setSelectedNotes([]);
        }
      }
    }
  };

  useLayoutEffect(() => {
    const press = pendingRegionPress.current;
    if (!press) return;
    pendingRegionPress.current = null;
    handleGridMouseDown(press);
  }, [clip.clip_id]);

  const handleGridDoubleClick = (e: MouseEvent<HTMLDivElement>) => {
    if (busy || !midiContent || e.button !== 0) return;
    const { x, y } = getMouseCoords(e);
    const note = findNoteAtPoint(x, y);
    e.preventDefault();
    e.stopPropagation();
    setEditMode("idle");
    setRubberbandStart(null);
    setRubberbandCurrent(null);
    if (note) {
      onApplyBatch({ label: t("cmd.deleteMidiNotes"), commands: [{ kind: "delete_notes", payload: { clip: clip.clip_id, notes: [note] } }] });
      setSelectedNotes(previous => previous.filter(selected => !isNoteSelected(selected, [note])));
    } else if (toolMode === "select") {
      addNoteAtPoint(x, y, !e.altKey);
    }
  };

  const handleGridMouseMove = (e: MouseEvent<HTMLDivElement>) => {
    if (busy || !midiContent) return;

    const { x, y } = getMouseCoords(e);
    const rowKey = Math.max(0, Math.min(127, yToKey(y, zoomY)));
    setHoverKey((previous) => (previous === rowKey ? previous : rowKey));
    if (editMode === "idle") {
      let zone: "none" | "body" | "resize" = "none";
      for (const note of notes) {
        zone = noteHitZone(noteAtEditorPosition(note), x, y, zoomX, zoomY);
        if (zone !== "none") break;
      }
      setHoverZone((previous) => (previous === zone ? previous : zone));
      return;
    }
    const tick = xToTick(x, zoomX);
    const key = yToKey(y, zoomY);
    const useSnap = !e.altKey;
    const snTick = snapLocalTick(tick, useSnap);

    if (editMode === "draw" && draggedNotes?.length) {
      const start = dragStartTick;
      const end = Math.max(start + MIN_NOTE_LEN, snTick);
      const len = Math.min(clipLen - start, end - start);
      setDraggedNotes([{ ...draggedNotes[0], len: Math.max(Math.min(MIN_NOTE_LEN, clipLen - start), len) }]);
    } else if (editMode === "move" && selectedNotes.length > 0) {
      const requestedDelta = snTick - dragStartTick;
      const earliestStart = Math.min(...selectedNotes.map((note) => note.start - localStartTick));
      const latestEnd = Math.max(...selectedNotes.map((note) => note.start - localStartTick + note.len));
      const deltaTicks = Math.max(
        -earliestStart,
        Math.min(Math.max(0, clipLen - latestEnd), requestedDelta),
      );
      const deltaKey = key - dragStartKey;

      if (deltaTicks !== 0 || deltaKey !== 0) {
        const preview = selectedNotes.map((n) => ({
          ...n,
          start: Math.max(localStartTick, n.start + deltaTicks),
          key: Math.max(0, Math.min(127, n.key + deltaKey)),
        }));
        setDraggedNotes(preview);
        setDragCurrentTick(snTick);
        setDragCurrentKey(key);
      }
    } else if (editMode === "resize" && selectedNotes.length > 0) {
      // We resize the selected notes relative to the drag start
      const deltaTicks = snTick - dragStartTick;
      const preview = selectedNotes.map((n) => {
        const maximumLength = Math.max(1, clipLen - (n.start - localStartTick));
        const minimumLength = Math.min(MIN_NOTE_LEN, maximumLength);
        return {
          ...n,
          len: Math.max(minimumLength, Math.min(maximumLength, n.len + deltaTicks)),
        };
      });
      setDraggedNotes(preview);
    } else if (editMode === "rubberband" && rubberbandStart) {
      const clientRect = e.currentTarget.getBoundingClientRect();
      const currentX = e.clientX - clientRect.left - tickToX(activeOffset, zoomX);
      const currentY = e.clientY - clientRect.top;
      setRubberbandCurrent({ x: currentX, y: currentY });

      // Identify selected notes in rubberband
      const rX1 = Math.min(rubberbandStart.x, currentX);
      const rX2 = Math.max(rubberbandStart.x, currentX);
      const rY1 = Math.min(rubberbandStart.y, currentY);
      const rY2 = Math.max(rubberbandStart.y, currentY);

      const t1 = xToTick(rX1, zoomX);
      const t2 = xToTick(rX2, zoomX);
      const k1 = yToKey(rY2, zoomY); // bottom Y is min key
      const k2 = yToKey(rY1, zoomY); // top Y is max key

      const editorNotes = notes.map(noteAtEditorPosition);
      const matched = getNotesInRubberband(editorNotes, t1, t2, k1, k2)
        .map((editorNote) => notes[editorNotes.indexOf(editorNote)]);
      setSelectedNotes((prev) => {
        if (e.shiftKey) {
          // Union
          const next = [...prev];
          matched.forEach((m) => {
            if (!isNoteSelected(m, next)) next.push(m);
          });
          return next;
        }
        return matched;
      });
    }
  };

  const handleGridMouseUp = (e: MouseEvent<HTMLDivElement>) => {
    if (busy || !midiContent) {
      setEditMode("idle");
      setDraggedNotes(null);
      setRubberbandStart(null);
      setRubberbandCurrent(null);
      return;
    }

    if (editMode === "draw" && draggedNotes?.length) {
      const note = draggedNotes[0];
      onApplyBatch({
        label: t("cmd.addMidiNote"),
        commands: [{ kind: "add_notes", payload: { clip: clip.clip_id, notes: [note] } }],
      });
      setLastNoteLen(note.len);
      setSelectedNotes([note]);
      auditionNote(note.key, note.velocity);
    } else if (editMode === "move" && draggedNotes) {
      // Core applies commands sequentially. Move first, then identify notes by
      // their moved values before transposing, otherwise a two-axis drag fails.
      const movePairs = selectedNotes.map((orig, idx) => ({ orig, moved: draggedNotes[idx] }));
      const timeDirection = dragCurrentTick - dragStartTick;
      const orderedMovePairs = [...movePairs].sort((left, right) => timeDirection > 0
        ? right.orig.start - left.orig.start
        : left.orig.start - right.orig.start);
      const commands: Command[] = orderedMovePairs
        .filter(({ orig, moved }) => orig.start !== moved.start)
        .map(({ orig, moved }) => ({
          kind: "move_notes",
          payload: { clip: clip.clip_id, from: [orig], start: moved.start },
        }));
      const notesAfterTimeMove = selectedNotes.map((orig, idx) => ({
        ...orig,
        start: draggedNotes[idx].start,
      }));
      const keyDiffs = draggedNotes.map((dn, idx) => dn.key - selectedNotes[idx].key);
      const uniqueKeyDiff = Array.from(new Set(keyDiffs));
      if (uniqueKeyDiff.length === 1 && uniqueKeyDiff[0] !== 0) {
        commands.push({
          kind: "transpose_notes",
          payload: {
            clip_id: clip.clip_id,
            note_ids: notesAfterTimeMove,
            semitones: uniqueKeyDiff[0],
          },
        });
      } else {
        // If notes have different transpositions, issue individual transpose command for each note
        draggedNotes.forEach((dn, idx) => {
          const diff = dn.key - selectedNotes[idx].key;
          if (diff !== 0) {
            commands.push({
              kind: "transpose_notes",
              payload: {
                clip_id: clip.clip_id,
                note_ids: [notesAfterTimeMove[idx]],
                semitones: diff,
              },
            });
          }
        });
      }

      if (commands.length > 0) {
        onApplyBatch({ label: t("cmd.moveMidiNotes"), commands });
        setSelectedNotes(draggedNotes);
        draggedNotes.forEach((note, index) => { if (note.key !== selectedNotes[index]?.key) auditionNote(note.key, note.velocity); });
      }
    } else if (editMode === "resize" && draggedNotes) {
      // Apply resize batch
      const commands: Command[] = selectedNotes.map((orig, idx) => ({
        kind: "resize_notes",
        payload: {
          clip: clip.clip_id,
          from: [orig],
          len: draggedNotes[idx].len,
        },
      }));

      onApplyBatch({
        label: t("cmd.resizeMidiNotes"),
        commands,
      });

      // Update last note len for future draws
      if (draggedNotes.length > 0) {
        setLastNoteLen(draggedNotes[0].len);
      }
      setSelectedNotes(draggedNotes);
    }

    setEditMode("idle");
    setDraggedNotes(null);
    setRubberbandStart(null);
    setRubberbandCurrent(null);
  };

  // Velocity Lane Mouse Event Handlers
  const handleVelocityMouseDown = (e: MouseEvent<HTMLDivElement>) => {
    if (busy || !midiContent || e.button !== 0) return;
    scrollContainerRef.current?.focus();
    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left + e.currentTarget.scrollLeft - 26 - tickToX(activeOffset, zoomX);
    const hits = notes.filter((note) => Math.abs(tickToX(note.start - localStartTick, zoomX) - x) <= 7);
    const hit = hits[0];
    if (!hit) return;
    const selectionChangesToChord = hits.some((note) => !isNoteSelected(note, selectedNotes));
    if (selectionChangesToChord) {
      setSelectedNotes(hits);
      setSelectedEventIndices([]);
    }
    const selection = selectionChangesToChord ? hits : selectedNotes;
    velocityDragBaseRef.current = { y: e.clientY, values: new Map(selection.map((note) => [JSON.stringify(note), note.velocity])) };
    setEditMode("velocity");
    handleVelocityDrag(e);
  };

  const handleVelocityMouseMove = (e: MouseEvent<HTMLDivElement>) => {
    if (editMode !== "velocity" || busy || !midiContent) return;
    handleVelocityDrag(e);
  };

  const handleVelocityMouseUp = () => {
    if (editMode === "velocity" && selectedNotes.length > 0 && velocityDragVal !== null) {
      const velocityAfterDrag = (note: MidiNote) => Math.max(1, Math.min(127,
        (velocityDragBaseRef.current?.values.get(JSON.stringify(note)) ?? note.velocity) + velocityDragVal - velocityDragPeak));
      const selectedAtCommit = [...selectedNotes];
      const selectionEpoch = selectionCommitEpochRef.current;
      const batch = {
        label: t("cmd.setMidiVelocity"),
        commands: selectedAtCommit.map((note) => ({
            kind: "set_note_velocity",
            payload: {
              clip: clip.clip_id,
              from: [note],
              velocity: velocityAfterDrag(note),
            },
          })),
      } satisfies Batch;
      try {
        void Promise.resolve(onApplyBatch(batch)).then((applied) => {
          if (applied === false || selectionCommitEpochRef.current !== selectionEpoch) return;
          setSelectedNotes(selectedAtCommit.map((note) => ({ ...note, velocity: velocityAfterDrag(note) })));
        }).catch(() => undefined);
      } catch {
        // Keep the committed note values visible when the batch cannot be submitted.
      }
    }
    velocityDragBaseRef.current = null;
    setEditMode("idle");
    setVelocityDragVal(null);
  };

  const handleVelocityDrag = (e: MouseEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const clickY = e.clientY - rect.top;
    // Map clickY (0 to rect.height) to velocity (127 to 1)
    const ratio = 1 - Math.max(0, Math.min(1, clickY / rect.height));
    const base = velocityDragBaseRef.current;
    const baseValue = base ? Math.max(...base.values.values()) : Math.round(ratio * 127);
    const newVelocity = Math.max(1, Math.min(127, baseValue + (base ? Math.round((base.y - e.clientY) / Math.max(1, rect.height) * 127) : 0)));
    setVelocityDragVal(newVelocity);

    // If there is a selection, we also want to visually preview the change if possible
    // (for simplicity, we just store the current drag velocity and render it)
  };

  // CC/PB Lane Mouse Event Handlers
  const handleCcMouseDown = (e: MouseEvent<HTMLDivElement>) => {
    if (busy || !midiContent || e.button !== 0) return;
    scrollContainerRef.current?.focus();
    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left + e.currentTarget.scrollLeft - tickToX(activeOffset, zoomX);
    const y = e.clientY - rect.top;

    if (multiRegion && (xToTick(x, zoomX) < 0 || xToTick(x, zoomX) >= clipLen)) return;
    const clickedIndex = findEventAt(x, y);

    if (clickedIndex !== null) {
      setEditMode("cc_move");
      setCcDragStartIndex(clickedIndex);
      setSelectedEventIndices([clickedIndex]);
      setDragStartTick(xToTick(x, zoomX));
      const ev = midiContent?.events?.[clickedIndex];
      if (ev) {
        setDragStartKey(getEventValue(ev.kind));
      }
      setSelectedNotes([]);
    } else {
      setSelectedEventIndices([]);
    }
  };

  const handleCcMouseMove = (e: MouseEvent<HTMLDivElement>) => {
    if (busy || !midiContent) return;
    if (editMode !== "cc_move" || ccDragStartIndex === null) return;

    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left + e.currentTarget.scrollLeft - tickToX(activeOffset, zoomX);
    const y = e.clientY - rect.top;

    const useSnap = !e.altKey;
    const lastPlayableTick = Math.max(0, clipLen - 1);
    const currentTick = Math.min(lastPlayableTick, snapLocalTick(xToTick(x, zoomX), useSnap));
    const currentValue = yToEventValue(y);

    const origEvent = midiContent?.events?.[ccDragStartIndex];
    if (origEvent) {
      setDraggedEvents({
        [ccDragStartIndex]: {
          at: Math.max(0, currentTick),
          value: currentValue,
        },
      });
    }
  };

  const handleCcMouseUp = (e: MouseEvent<HTMLDivElement>) => {
    if (editMode === "cc_move" && ccDragStartIndex !== null && draggedEvents?.[ccDragStartIndex]) {
      const { at: newTick, value: newValue } = draggedEvents[ccDragStartIndex];
      const origEvent = midiContent?.events?.[ccDragStartIndex];

      if (origEvent) {
        const deltaTicks = newTick - (origEvent.at - localStartTick);
        const valueChanged = newValue !== getEventValue(origEvent.kind);
        const tickChanged = deltaTicks !== 0;

        const commands: Command[] = [];
        // Changing value does not reorder events. Do it before moving because
        // move_midi_events sorts the lane and can change the selected index.
        if (valueChanged) {
          commands.push({
            kind: "set_midi_event_value",
            payload: {
              clip: clip.clip_id,
              index: ccDragStartIndex,
              value: newValue,
            },
          });
        }
        if (tickChanged) {
          commands.push({
            kind: "move_midi_events",
            payload: {
              clip: clip.clip_id,
              indices: [ccDragStartIndex],
              delta_ticks: deltaTicks,
            },
          });
        }

        if (commands.length > 0) {
          const expectedKind: MidiEventKind = valueChanged
            ? origEvent.kind.kind === "program_change"
              ? { ...origEvent.kind, program: newValue }
              : { ...origEvent.kind, value: newValue }
            : origEvent.kind;
          const pending = {
            clipId: clip.clip_id,
            index: ccDragStartIndex,
            baseline: [...(midiContent?.events ?? [])],
            expected: { ...origEvent, at: origEvent.at + deltaTicks, kind: expectedKind },
          };
          pendingEventSelectionCommitRef.current = pending;
          try {
            void Promise.resolve(onApplyBatch({
              label: t("cmd.editMidiEvent"),
              commands,
            })).then((applied) => {
              if (applied === false && pendingEventSelectionCommitRef.current === pending) {
                pendingEventSelectionCommitRef.current = null;
              }
            }).catch(() => {
              if (pendingEventSelectionCommitRef.current === pending) pendingEventSelectionCommitRef.current = null;
            });
          } catch {
            pendingEventSelectionCommitRef.current = null;
          }
        }
      }
    }
    setEditMode("idle");
    setCcDragStartIndex(null);
    setDraggedEvents(null);
  };

  const handleCcDoubleClick = (e: MouseEvent<HTMLDivElement>) => {
    if (busy || !midiContent) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left + e.currentTarget.scrollLeft - tickToX(activeOffset, zoomX);
    const y = e.clientY - rect.top;

    if (multiRegion && (xToTick(x, zoomX) < 0 || xToTick(x, zoomX) >= clipLen)) return;
    const clickedIndex = findEventAt(x, y);

    if (clickedIndex !== null) {
      onApplyBatch({
        label: t("cmd.deleteMidiEvent"),
        commands: [
          {
            kind: "delete_midi_events",
            payload: {
              clip: clip.clip_id,
              indices: [clickedIndex],
            },
          },
        ],
      });
      setSelectedEventIndices([]);
    } else {
      const useSnap = !e.altKey;
      const at = Math.min(
        Math.max(0, clipLen - 1),
        snapLocalTick(xToTick(x, zoomX), useSnap),
      );
      const value = yToEventValue(y);

      let kind: MidiEventKind;
      if (laneType === "pitch_bend") {
        kind = { kind: "pitch_bend", value };
      } else if (laneType === "control_change") {
        kind = { kind: "control_change", controller: ccNumber, value };
      } else if (laneType === "program_change") {
        kind = { kind: "program_change", program: value };
      } else {
        kind = { kind: "channel_pressure", value };
      }

      const newEvent: MidiEvent = { at: at + localStartTick, kind, channel: midiChannel };

      onApplyBatch({
        label: t("cmd.addMidiEvent"),
        commands: [
          {
            kind: "add_midi_events",
            payload: {
              clip: clip.clip_id,
              events: [newEvent],
            },
          },
        ],
      });
    }
  };

  // Generate only visible bar/beat lines so a long clip does not create a full-length grid array.
  const visibleGridLines = useMemo(() => {
    const lines = [];
    const map = meterSegments.length ? meterSegments : [
      { id: "default", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } },
    ];
    const scrollLeft = visibleArea.width > 0 ? visibleArea.left : 0;
    const viewportWidth = visibleArea.width > 0 ? visibleArea.width : 1000;
    const visibleStartTick = Math.max(0, xToTick(Math.max(0, scrollLeft - 160), zoomX));
    const visibleEndTick = Math.min(totalTicks, xToTick(scrollLeft + viewportWidth + 160, zoomX));
    let projectTick = timelineOrigin + visibleStartTick;
    const projectEndTick = timelineOrigin + visibleEndTick;
    while (projectTick <= projectEndTick) {
      let activeIndex = 0;
      for (let index = 1; index < map.length; index++) {
        if (map[index].start_beat > projectTick) break;
        activeIndex = index;
      }
      const active = map[activeIndex];
      const beatTicks = TICKS_PER_QUARTER * 4 / active.time_signature.denominator;
      const elapsed = Math.max(0, projectTick - active.start_beat);
      let gridTick = active.start_beat + Math.ceil(elapsed / beatTicks) * beatTicks;
      const nextChange = map[activeIndex + 1]?.start_beat;
      if (nextChange !== undefined && nextChange < gridTick) gridTick = nextChange;
      const localTick = gridTick - timelineOrigin;
      if (localTick >= visibleStartTick && localTick <= visibleEndTick && localTick < totalTicks) {
        const gridPosition = meterPosition(gridTick, meterSegments);
        lines.push({
          x: tickToX(localTick, zoomX),
          isBar: gridPosition.isBar,
          label: gridPosition.isBar ? `${gridPosition.bar}` : "",
        });
      }
      projectTick = gridTick + 1;
    }
    return lines;
  }, [timelineOrigin, meterSegments, totalTicks, zoomX, visibleArea.left, visibleArea.width]);

  // Keys array (127 down to 0)
  const keys = useMemo(() => {
    const arr = [];
    for (let k = 127; k >= 0; k--) {
      arr.push(k);
    }
    return arr;
  }, []);

  const handleTranspose = (semitones: number) => {
    if (selectedNotes.length === 0) return;
    onApplyBatch({
      label: t("cmd.transposeMidiNotes"),
      commands: [
        {
          kind: "transpose_notes",
          payload: {
            clip_id: clip.clip_id,
            note_ids: selectedNotes,
            semitones,
          },
        },
      ],
    });
    setSelectedNotes((prev) =>
      prev.map((n) => ({ ...n, key: Math.max(0, Math.min(127, n.key + semitones)) }))
    );
  };

  const handleHumanize = () => {
    if (selectedNotes.length === 0) return;
    onApplyBatch({
      label: t("cmd.humanizeMidiNotes"),
      commands: [
        {
          kind: "humanize_notes",
          payload: {
            clip_id: clip.clip_id,
            note_ids: selectedNotes,
            timing_range: 20000,
            velocity_range: 10,
            seed: Math.floor(Math.random() * 100000),
          },
        },
      ],
    });
  };

  const handleLegato = () => {
    if (selectedNotes.length === 0) return;
    onApplyBatch({
      label: t("cmd.legatoMidiNotes"),
      commands: [
        {
          kind: "legato_notes",
          payload: {
            clip_id: clip.clip_id,
            note_ids: selectedNotes,
          },
        },
      ],
    });
  };

  // A draw preview is an additional note. Move/resize previews replace only
  // their selected originals so every unrelated note remains visible.
  const activeNotes = editMode === "draw" && draggedNotes
    ? [...notes, ...draggedNotes]
    : draggedNotes
      ? (() => {
        const previewsByOriginal = new Map<string, MidiNote[]>();
        selectedNotes.forEach((note, index) => {
          const previews = previewsByOriginal.get(noteValueKey(note)) ?? [];
          previews.push(draggedNotes[index]);
          previewsByOriginal.set(noteValueKey(note), previews);
        });
        return notes.map((note) => {
          const previews = previewsByOriginal.get(noteValueKey(note));
          return previews?.length ? previews.shift()! : note;
        });
      })()
      : notes;
  const visibleTickStart = Math.max(0, xToTick(Math.max(0, visibleArea.left - 60) - 200, zoomX));
  const visibleTickEnd = xToTick(Math.max(0, visibleArea.left - 60) + visibleArea.width + 400, zoomX);
  const visibleNotes = activeNotes.flatMap((sourceNote, index) => {
    const localNote = noteAtEditorPosition(sourceNote);
    if (multiRegion && (localNote.start + localNote.len <= 0 || localNote.start >= clipLen)) return [];
    const note = { ...localNote, start: localNote.start + activeOffset };
    return visibleArea.height === 0 || (note.start + note.len >= visibleTickStart && note.start <= visibleTickEnd
      && keyToY(note.key, zoomY) + zoomY >= visibleArea.top - 100 && keyToY(note.key, zoomY) <= visibleArea.top + visibleArea.height + 100)
      ? [{ note, sourceNote, index }] : [];
  });
  const visibleKeys = visibleArea.height === 0 ? keys : keys.filter((key) => keyToY(key, zoomY) + zoomY >= visibleArea.top - 50 && keyToY(key, zoomY) <= visibleArea.top + visibleArea.height + 50);
  const magicNoteIds = useMemo(() => magicCommit?.midiNoteIds[clip.clip_id] ?? [], [magicCommit, clip.clip_id]);
  const magicArrival = useMagicArrival(magicCommit, revision, clip.clip_id, magicNoteIds);
  const magicNoteIdsByIndex = useMemo(() => {
    const seen = new Map<string, number>();
    return activeNotes.map((note) => {
      const identity = `${note.start}-${note.len}-${note.key}-${note.velocity}-${note.channel ?? 0}`;
      const ordinal = seen.get(identity) ?? 0;
      seen.set(identity, ordinal + 1);
      return midiNoteMagicId(note, ordinal);
    });
  }, [activeNotes]);

  return (
    <section className="piano-roll-container" onKeyDown={handleKeyDown}>
      {/* 1. Header Toolbar */}
      <div className="piano-roll-toolbar piano-ux-toolbar">
        <div className="toolbar-left">
          <h2 className="sr-only">{t("piano.title")}</h2>
          {multiRegion && <select aria-label={t("piano.title")} value={clip.clip_id} disabled={busy}
            onChange={event => setActiveRegionId(event.target.value)}>
            {regionBounds.map(region => <option key={region.clip.clip_id} value={region.clip.clip_id}>
              {region.trackName} · {meterPosition(region.start, meterSegments).bar}
            </option>)}
          </select>}
          <span className="notes-counter">
            {t("piano.notesCount", { count: notes.length })}
            {selectedNotes.length > 0 && ` ${t("piano.selectedCount", { count: selectedNotes.length })}`}
          </span>
        </div>

        <div className="toolbar-middle">
          <div className="control-group piano-tool-selector" role="group" aria-label={t("piano.toolMode")}>
            <span className="group-label" aria-hidden="true">{t("piano.groupTool")}</span>
            <button
              className={`tool-btn ${toolMode === "select" ? "active" : ""}`}
              onClick={() => setToolMode("select")}
              title={`${t("piano.selectToolHint")} (V)`}
              aria-pressed={toolMode === "select"}
            >
              <Icon name="select" /> {t("piano.selectTool")}
            </button>
            <button
              className={`tool-btn ${toolMode === "draw" ? "active" : ""}`}
              onClick={() => setToolMode("draw")}
              title={`${t("piano.drawToolHint")} (D)`}
              aria-pressed={toolMode === "draw"}
            >
              <Icon name="draw" /> {t("piano.drawTool")}
            </button>
          </div>

          {/* Snap: one toggle plus the grid size it uses */}
          <div className="control-group" role="group" aria-label={t("timeline.snap")}>
            <button
              className={`tool-btn ${snapMode !== "off" ? "active" : ""}`}
              onClick={() => onSnapModeChange(snapMode === "off" ? "1/16" : "off")}
              title={`${t("timeline.snap")}: ${snapMode !== "off" ? t("piano.snapOn") : t("piano.snapOffState")} (${t("piano.snapAltHint")})`}
              aria-label={t("timeline.snap")} aria-pressed={snapMode !== "off"}
            >
              <Icon name="snap" /> {t("timeline.snap")}
            </button>
            <select
              value={snapMode}
              onChange={(e) => onSnapModeChange(e.target.value as SnapMode)}
              className="snap-select" aria-label={t("piano.snapGrid")} title={t("piano.snapGrid")}
            >
              <option value="off">{t("timeline.snapOff")}</option>
              <option value="auto">{t("piano.snapAuto")}</option>
              <option value="bar">{t("piano.snapBar")}</option>
              <option value="1/2">1/2</option>
              <option value="beat">{t("piano.snapBeat")}</option>
              <option value="1/8">1/8</option>
              <option value="1/16">1/16</option>
              <option value="1/32">1/32</option>
              <option value="1/2t">1/2t</option>
              <option value="1/4t">1/4t</option>
              <option value="1/8t">1/8t</option>
              <option value="1/16t">1/16t</option>
            </select>
          </div>

          {/* Follow Playhead */}
          <button
            className={`tool-btn ${followPlayhead ? "active" : ""}`}
            onClick={() => setFollowPlayhead((prev) => !prev)}
            title={t("timeline.follow")} aria-label={t("timeline.follow")} aria-pressed={followPlayhead}
          >
            <Icon name="target" /> {t("timeline.follow")}
          </button>

          {/* Zoom controls */}
          <div className="control-group" role="group" aria-label={t("piano.zoomH")} title={t("piano.wheelHint")}>
            <span className="group-label" aria-hidden="true">{t("piano.zoomH")}</span>
            <button aria-label={`${t("piano.zoomH")} ${t("timeline.zoomOut")}`} title={`${t("piano.zoomH")} ${t("timeline.zoomOut")}`} className="tool-btn" onClick={() => setZoomX((z) => clampZoom(z - 25, PIANO_ZOOM_X_RANGE))}><Icon name="minus" /></button>
            <button aria-label={`${t("piano.zoomH")} ${t("timeline.zoomIn")}`} title={`${t("piano.zoomH")} ${t("timeline.zoomIn")}`} className="tool-btn" onClick={() => setZoomX((z) => clampZoom(z + 25, PIANO_ZOOM_X_RANGE))}><Icon name="plus" /></button>
          </div>

          <div className="control-group" role="group" aria-label={t("piano.zoomV")} title={t("piano.wheelHint")}>
            <span className="group-label" aria-hidden="true">{t("piano.zoomV")}</span>
            <button aria-label={`${t("piano.zoomV")} ${t("timeline.zoomOut")}`} title={`${t("piano.zoomV")} ${t("timeline.zoomOut")}`} className="tool-btn" onClick={() => setManualZoomY(clampZoom(zoomY - 4, PIANO_ZOOM_Y_RANGE))}><Icon name="minus" /></button>
            <button aria-label={`${t("piano.zoomV")} ${t("timeline.zoomIn")}`} title={`${t("piano.zoomV")} ${t("timeline.zoomIn")}`} className="tool-btn" onClick={() => setManualZoomY(clampZoom(zoomY + 4, PIANO_ZOOM_Y_RANGE))}><Icon name="plus" /></button>
          </div>
        </div>

        <div className="piano-lane-toggles" role="group" aria-label={t("piano.expressionLanes")}>
          <button type="button" className={`tool-btn${velocityOpen ? " active" : ""}`} aria-expanded={velocityOpen}
            aria-controls={`${laneId}-velocity`} title={t("piano.velocity")}
            onClick={() => {
              setVelocityOpen(open => !open);
              if (editMode === "velocity") { setEditMode("idle"); setVelocityDragVal(null); }
            }}>
            <Icon name="audio" /> {t("piano.velocity")}
          </button>
          <button type="button" className={`tool-btn${controllersOpen ? " active" : ""}`} aria-expanded={controllersOpen}
            aria-controls={`${laneId}-controllers`} aria-label={t("piano.controllerLane")} title={t("piano.controllerLane")}
            onClick={() => {
              setControllersOpen(open => !open);
              setSelectedEventIndices([]);
              if (editMode === "cc_move") { setEditMode("idle"); setDraggedEvents(null); setCcDragStartIndex(null); }
            }}>
            <Icon name="mix" /> <span aria-hidden="true">CC/PB</span>
          </button>
        </div>

        {/* Selected note tools */}
        <details className="piano-note-actions" onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            event.currentTarget.open = false;
            event.currentTarget.querySelector("summary")?.focus();
          }
        }} onClick={(event) => {
          if (event.target instanceof Element && event.target.closest("button:not(:disabled)")) event.currentTarget.open = false;
        }}>
          <summary>{t("piano.noteActions")}</summary>
        <div className="toolbar-right">
          <label>{t("piano.quantizeGrid")} <select aria-label={t("piano.quantizeGrid")} value={quantizePreferences.grid} onChange={e => updateQuantizePreferences({ ...quantizePreferences, grid: e.target.value as QuantizeGrid })}>{QUANTIZE_GRIDS.map(grid => <option key={grid} value={grid}>{grid}</option>)}</select></label>
          <label>{t("piano.quantizeStrength")} <input aria-label={t("piano.quantizeStrength")} type="number" min="0" max="100" value={Math.round(quantizePreferences.strength * 100)} onChange={e => updateQuantizePreferences({ ...quantizePreferences, strength: Math.max(0, Math.min(100, Number(e.target.value))) / 100 })} />%</label>
          <label>{t("piano.quantizeSwing")} <input aria-label={t("piano.quantizeSwing")} type="number" min="0" max="100" value={Math.round(quantizePreferences.swing * 100)} onChange={e => updateQuantizePreferences({ ...quantizePreferences, swing: Math.max(0, Math.min(100, Number(e.target.value))) / 100 })} />%</label>
          <label><input type="checkbox" checked={quantizePreferences.quantizeEnd} onChange={e => updateQuantizePreferences({ ...quantizePreferences, quantizeEnd: e.target.checked })} />{t("piano.quantizeEnds")}</label>
          <button
            className="tool-btn action-btn"
            disabled={busy || selectedNotes.length === 0}
            onClick={handleQuantize}
            title={t("piano.quantize")} aria-label={t("piano.quantize")}
          >
            {t("piano.quantize")}
          </button>
          <button
            className="tool-btn action-btn"
            disabled={busy || selectedNotes.length === 0}
            onClick={() => handleTranspose(1)}
            title={t("piano.transposeUp")} aria-label={t("piano.transposeUp")}
          >
            <Icon name="arrowUp" /> +1
          </button>
          <button
            className="tool-btn action-btn"
            disabled={busy || selectedNotes.length === 0}
            onClick={() => handleTranspose(-1)}
            title={t("piano.transposeDown")} aria-label={t("piano.transposeDown")}
          >
            <Icon name="arrowDown" /> -1
          </button>
          <button
            className="tool-btn action-btn"
            disabled={busy || selectedNotes.length === 0}
            onClick={handleHumanize}
            title={t("piano.humanize")} aria-label={t("piano.humanize")}
          >
            {t("piano.humanize")}
          </button>
          <button
            className="tool-btn action-btn"
            disabled={busy || selectedNotes.length === 0}
            onClick={handleLegato}
            title={t("piano.legato")} aria-label={t("piano.legato")}
          >
            {t("piano.legato")}
          </button>
          <button
            className="tool-btn action-btn danger-btn"
            disabled={busy || selectedNotes.length === 0}
            onClick={() => {
              onApplyBatch({
                label: t("cmd.deleteMidiNotes"),
                commands: [{ kind: "delete_notes", payload: { clip: clip.clip_id, notes: selectedNotes } }],
              });
              setSelectedNotes([]);
            }}
            title={t("piano.delete")} aria-label={t("piano.delete")}
          >
            <Icon name="delete" />
          </button>
        </div>
        </details>
      </div>
      {pasteFeedback && <div className="piano-paste-feedback" role="status" aria-live="polite">{pasteFeedback}</div>}

      {/* 2. Main Scroll Workspace */}
      <div
        className="piano-roll-workspace"
        data-follow-playhead={followPlayhead}
        ref={scrollContainerRef}
        onScroll={handleScroll}
        onWheel={(event) => event.stopPropagation()}
        tabIndex={0}
        aria-label={`${t("piano.ariaLabel")} (${toolMode === "draw" ? t("piano.drawTool") : t("piano.selectTool")})`}
      >
        <div
          className="piano-roll-grid-wrapper"
          style={{
            height: `${128 * zoomY}px`,
            width: `${tickToX(totalTicks, zoomX) + 100}px`,
            position: "relative",
          }}
        >
          {/* Key labels & keyboard on the left */}
          <div
            className="piano-keyboard"
            role="group"
            aria-label={t("piano.keyboard")}
            style={{
              width: "60px",
              height: "100%",
              position: "sticky",
              left: 0,
              zIndex: 2,
            }}
          >
            {visibleKeys.map((key) => {
              const isBlack = isBlackKey(key);
              const name = getKeyName(key);
              const showLabel = key % 12 === 0; // every C carries its octave
              return (
                <div
                  key={key}
                  className={`keyboard-key ${isBlack ? "black" : "white"}${key % 12 === 0 || key % 12 === 5 ? " edge" : ""}${hoverKey === key ? " hot" : ""}`}
                  data-key={key}
                  title={name}
                  onMouseDown={() => auditionNote(key)}
                  onMouseEnter={() => setHoverKey(key)}
                  onMouseLeave={() => setHoverKey(null)}
                  style={{
                    height: `${zoomY}px`,
                    top: `${keyToY(key, zoomY)}px`,
                    position: "absolute",
                    width: "100%",
                  }}
                >
                  {showLabel && <span className="key-label">{name}</span>}
                </div>
              );
            })}
          </div>

          {/* Grid Background with lanes */}
          <div
            className="grid-lanes"
            style={{
              position: "absolute",
              top: 0,
              left: "60px",
              right: 0,
              height: "100%",
              pointerEvents: "none",
            }}
          >
            {visibleKeys.map((key) => (
              <div
                key={key}
                className={`grid-lane ${isBlackKey(key) ? "black-lane" : "white-lane"}${hoverKey === key ? " hot" : ""}${scaleKey && !keyContains(scaleKey, key) ? " out-of-scale" : ""}${scaleKey && key % 12 === scaleKey.tonic ? " tonic" : ""}`}
                style={{
                  height: `${zoomY}px`,
                  top: `${keyToY(key, zoomY)}px`,
                  position: "absolute",
                  width: "100%",
                }}
              />
            ))}
            {guideChords.map((chord) => {
              const left = tickToX(chord.start - timelineOrigin, zoomX);
              const width = Math.max(1, tickToX(chord.length, zoomX));
              const tones = chordPitchClasses(chord.symbol);
              const bass = chordBassPitchClass(chord.symbol);
              return visibleKeys.filter((key) => tones.includes(key % 12) || key % 12 === bass).map((key) => (
                <div key={`${chord.id}-${key}`} className={`chord-tone-guide${key % 12 === bass ? " bass" : ""}`}
                  style={{ position: "absolute", left, width, top: keyToY(key, zoomY), height: zoomY }} />
              ));
            })}
            {guideChords.map((chord) => (
              <div key={`label-${chord.id}`} className="chord-guide-label"
                style={{ position: "absolute", left: tickToX(chord.start - timelineOrigin, zoomX), top: visibleArea.top + 2, maxWidth: Math.max(16, tickToX(chord.length, zoomX) - 4) }}>
                {chordName(chord.symbol, keyPrefersFlats(keyAt(harmony, chord.start)))}
              </div>
            ))}
          </div>

          {/* Vertical Grid Measure Lines */}
          <div
            className="grid-vertical-lines"
            style={{
              position: "absolute",
              top: 0,
              bottom: 0,
              left: "60px",
              right: 0,
              pointerEvents: "none",
            }}
          >
            {visibleGridLines.map((line, idx) => (
              <div
                key={idx}
                className={`grid-v-line ${line.isBar ? "bar-line" : "beat-line"}`}
                style={{
                  left: `${line.x}px`,
                  position: "absolute",
                  height: "100%",
                }}
              >
                {line.isBar && <span className="bar-label">{line.label}</span>}
              </div>
            ))}
          </div>

          <PianoPlayheadLayer absolute={multiRegion} clip={clip} sampleRate={sampleRate} tempoBpm={tempoBpm} tempoChanges={tempoChanges}
            zoomX={zoomX} playing={playing} followPlayhead={followPlayhead} scrollContainerRef={scrollContainerRef} store={playheadStore} />

          {/* Notes Interactive Area */}
          <div
            className={`grid-notes-area ${toolMode === "draw" ? "piano-draw-mode" : ""}`}
            onMouseDownCapture={event => {
              if (!multiRegion || busy || event.button !== 0) return;
              const { x, y } = getMouseCoords(event);
              const songX = x + tickToX(activeOffset, zoomX);
              const songTick = xToTick(songX, zoomX);
              const hit = pianoRegionAtPoint(regionBounds, clip.clip_id, songTick, region =>
                region.clip.content.type === "midi" && region.clip.content.value.notes.some(note =>
                  noteHitZone({ ...note, start: note.start - region.sourceOffset }, songX, y, zoomX, zoomY) !== "none"));
              if (!hit || hit.clip.clip_id === clip.clip_id) return;
              event.stopPropagation();
              pendingRegionPress.current = { ...event, currentTarget: event.currentTarget };
              setActiveRegionId(hit.clip.clip_id);
            }}
            onMouseDown={handleGridMouseDown}
            onMouseMove={handleGridMouseMove}
            onMouseUp={handleGridMouseUp}
            onMouseLeave={(e) => {
              setHoverKey(null);
              setHoverZone("none");
              handleGridMouseUp(e);
            }}
            onDoubleClick={handleGridDoubleClick}
            style={{
              position: "absolute",
              top: 0,
              left: "60px",
              right: 0,
              height: "100%",
              cursor: editMode === "resize" || (editMode === "idle" && hoverZone === "resize")
                ? "ew-resize"
                : editMode === "move" ? "grabbing"
                : editMode === "idle" && hoverZone === "body" ? "grab"
                : undefined,
            }}
          >
            {multiRegion && regionBounds.map(region => <div key={region.clip.clip_id}
              className="piano-region-boundary" data-region-id={region.clip.clip_id}
              style={{ position: "absolute", left: tickToX(region.start, zoomX), width: tickToX(region.end - region.start, zoomX),
                top: 0, bottom: 0, borderInline: "1px solid var(--line)", pointerEvents: "none" }}>
              <span style={{ position: "sticky", top: 0, opacity: region.clip.clip_id === clip.clip_id ? 1 : 0.5 }}>{region.trackName}</span>
            </div>)}
            {multiRegion && regionBounds.filter(region => region.clip.clip_id !== clip.clip_id).flatMap(region =>
              region.clip.content.type === "midi" ? region.clip.content.value.notes.map((sourceNote, index) => {
                const start = sourceNote.start - region.sourceOffset;
                if (start + sourceNote.len <= region.start || start >= region.end) return null;
                if (visibleArea.height > 0 && (start + sourceNote.len < visibleTickStart || start > visibleTickEnd
                  || keyToY(sourceNote.key, zoomY) + zoomY < visibleArea.top - 100
                  || keyToY(sourceNote.key, zoomY) > visibleArea.top + visibleArea.height + 100)) return null;
                return <div key={`${region.clip.clip_id}:${index}`} className="grid-note piano-inactive-note"
                  data-region-id={region.clip.clip_id}
                  style={{ position: "absolute", left: tickToX(start, zoomX), width: Math.max(4, tickToX(sourceNote.len, zoomX)),
                    top: keyToY(sourceNote.key, zoomY), height: zoomY - 1, opacity: 0.35, backgroundColor: velocityColor(sourceNote.velocity) }}>
                  <span className="note-text-label">{getKeyName(sourceNote.key)}</span></div>;
              }) : [])}
            {/* Render midi notes */}
            {visibleNotes.map(({ note, sourceNote, index }) => {
              const noteX = tickToX(note.start, zoomX);
              const noteW = Math.max(4, tickToX(note.len, zoomX));
              const noteY = keyToY(note.key, zoomY);
              const selectionNote = (editMode === "move" || editMode === "resize") ? notes[index] ?? sourceNote : sourceNote;
              const isSelected = isNoteSelected(selectionNote, selectedNotes);
              const originalVelocity = velocityDragBaseRef.current?.values.get(JSON.stringify(sourceNote)) ?? note.velocity;
              const displayVelocity = isSelected && editMode === "velocity" && velocityDragVal !== null
                ? Math.max(1, Math.min(127, originalVelocity + velocityDragVal - velocityDragPeak))
                : note.velocity;
              const magicId = magicNoteIdsByIndex[index];
              const magicDelay = magicArrival.get(magicId);
              return (
                <div
                  key={`note-${index}`}
                  className={`grid-note ${isSelected ? "selected" : ""}${magicDelay !== undefined ? " partner-magic-note" : ""}`}
                  style={{
                    left: `${noteX}px`,
                    width: `${noteW}px`,
                    top: `${noteY}px`,
                    height: `${zoomY - 1}px`,
                    position: "absolute",
                    backgroundColor: velocityColor(displayVelocity),
                    ...(magicDelay !== undefined ? { "--partner-magic-delay": `${magicDelay}ms` } : {}),
                  } as CSSProperties}
                  title={`${t("piano.noteTitle", { key: note.key, velocity: note.velocity })} · ${t("piano.deleteNoteHint")}`}
                >
                  <span className="note-text-label">{getKeyName(note.key)}</span>
                  <span className="note-velocity" aria-hidden="true" style={{ width: `${Math.max(4, Math.min(100, (note.velocity / 127) * 100))}%` }} />
                  <div className="resize-handle" />
                </div>
              );
            })}

            {notes.length === 0 && midiContent && (
              <div
                className="piano-empty-hint"
                style={{ top: `${keyToY(63, zoomY)}px` }}
              >
                {toolMode === "draw" ? t("piano.drawToolHint") : t("piano.selectToolHint")}
              </div>
            )}

            {/* Rubberband Box Visual */}
            {editMode === "rubberband" && rubberbandStart && rubberbandCurrent && (
              <div
                className="rubberband-box"
                style={{
                  position: "absolute",
                  left: `${tickToX(activeOffset, zoomX) + Math.min(rubberbandStart.x, rubberbandCurrent.x)}px`,
                  top: `${Math.min(rubberbandStart.y, rubberbandCurrent.y)}px`,
                  width: `${Math.abs(rubberbandStart.x - rubberbandCurrent.x)}px`,
                  height: `${Math.abs(rubberbandStart.y - rubberbandCurrent.y)}px`,
                  pointerEvents: "none",
                }}
              />
            )}
          </div>
        </div>
      </div>

      <div className="piano-expression-lanes">
      {/* 3. Lower Velocity Lane */}
      <div id={`${laneId}-velocity`} className="piano-velocity-lane piano-ux-velocity-lane" hidden={!velocityOpen}>
        <div className="velocity-keyboard-spacer" style={{ width: "0px" }} />
        <div className="piano-expression-lane-heading">
          <strong>{t("piano.expression")}</strong>
          <span>{t("piano.velocity")}</span>
          {selectedNotes.length > 0 && <output>{selectedNotes.length === 1 ? selectedNotes[0].velocity : `${selectedNotes.length} ${t("piano.selectedCount", { count: selectedNotes.length })}`}</output>}
        </div>
        <div className="piano-velocity-axis" aria-hidden="true"><span>127</span><span>64</span><span>0</span></div>
        <div
          className="velocity-timeline-wrapper"
          ref={velocityContainerRef}
          onMouseDown={handleVelocityMouseDown}
          onMouseMove={handleVelocityMouseMove}
          onMouseUp={handleVelocityMouseUp}
          onMouseLeave={handleVelocityMouseUp}
          style={{
            overflowX: "auto",
            overflowY: "hidden",
            flexGrow: 1,
            height: "100%",
            position: "relative",
          }}
        >
          <div
            className="velocity-bar-area"
            style={{
              width: `${tickToX(totalTicks, zoomX) + 100}px`,
              height: "100%",
              position: "relative",
            }}
          >
            {/* Render velocity bars */}
            {notes.filter((note) => note.start - localStartTick + activeOffset >= visibleTickStart && note.start - localStartTick + activeOffset <= visibleTickEnd).map((note, index) => {
              const noteX = tickToX(note.start - localStartTick + activeOffset, zoomX);
              const isSelected = isNoteSelected(note, selectedNotes);
              const originalVelocity = velocityDragBaseRef.current?.values.get(JSON.stringify(note)) ?? note.velocity;
              // Preserve each selected note's velocity offset while previewing the shared drag.
              const vel = isSelected && editMode === "velocity" && velocityDragVal !== null
                ? Math.max(1, Math.min(127, originalVelocity + velocityDragVal - velocityDragPeak))
                : note.velocity;
              const heightPercent = (vel / 127) * 100;

              return (
                <div
                  key={`note-${index}`}
                  className={`velocity-bar ${isSelected ? "selected" : ""}`}
                  style={{
                    left: `${noteX}px`,
                    height: `${heightPercent}%`,
                    position: "absolute",
                    bottom: 0,
                  }}
                />
              );
            })}
          </div>
        </div>
      </div>

      {/* 4. CC/PitchBend Lane */}
      <div id={`${laneId}-controllers`} className="piano-cc-pb-lane" hidden={!controllersOpen} style={{ display: "flex", flex: "0 0 auto", borderTop: "1px solid var(--border-color, var(--line))", backgroundColor: "var(--surface-1)" }}>
        <div className="piano-cc-pane">
        {/* Left selector sidebar */}
        <div className="cc-selector-sidebar" style={{ width: "100%", display: "flex", flexDirection: "row", gap: "4px", padding: "4px", boxSizing: "border-box", borderBottom: "1px solid var(--line)", backgroundColor: "var(--surface-1)", zIndex: 2 }}>
          <strong className="piano-pitch-heading">{laneType === "pitch_bend" ? t("piano.pitchBend") : t("piano.laneType")}</strong>
          <select
            value={laneType}
            onChange={(e) => {
              const value = e.target.value;
              if (value === "pitch_bend" || value === "control_change" || value === "channel_pressure" || value === "program_change") {
                setLaneType(value);
              }
              setSelectedEventIndices([]);
            }}
            style={{ width: "100%", fontSize: "10px", padding: "2px", backgroundColor: "var(--surface-1)", color: "var(--text-primary)", border: "1px solid var(--line)" }}
            title={t("piano.laneType")}
          >
            <option value="pitch_bend">{t("piano.pitchBend")}</option>
            <option value="control_change">{t("piano.controlChange")}</option>
            <option value="channel_pressure">{t("piano.channelPressure")}</option>
            <option value="program_change">{t("piano.programChange")}</option>
          </select>

          <select aria-label={t("piano.midiChannel")} value={midiChannel}
            onChange={(e) => { setMidiChannel(Number(e.target.value)); setSelectedEventIndices([]); }}>
            {Array.from({ length: 16 }, (_, channel) => <option key={channel} value={channel}>{channel + 1}</option>)}
          </select>
          {laneType === "control_change" && (
            <div style={{ display: "flex", flexDirection: "column", gap: "2px" }}>
              <span style={{ fontSize: "9px", color: "var(--text-secondary)" }}>{t("piano.ccNumber")}</span>
              <input
                type="number"
                min={0}
                max={127}
                value={ccNumber}
                onChange={(e) => {
                  setCcNumber(Math.max(0, Math.min(127, Number(e.target.value))));
                  setSelectedEventIndices([]);
                }}
                style={{ width: "100%", fontSize: "10px", padding: "2px", background: "var(--surface-1)", color: "var(--text-primary)", border: "1px solid var(--line)" }}
              />
            </div>
          )}
          {selectedActiveEvent && <input
            className="piano-event-value-input"
            type="number"
            min={0}
            max={selectedActiveEvent.ev.kind.kind === "pitch_bend" ? 16_383 : 127}
            step={1}
            aria-label={t("piano.eventValue")}
            disabled={busy}
            onFocus={() => { cancelEventValueEditRef.current = false; }}
            value={eventValueDraft ?? String(selectedEventValue)}
            onChange={(event) => setEventValueDraft(event.target.value)}
            onBlur={(event) => {
              if (cancelEventValueEditRef.current) {
                cancelEventValueEditRef.current = false;
                setEventValueDraft(String(selectedEventValue));
                return;
              }
              commitEventValueDraft(selectedActiveEvent.index, selectedActiveEvent.ev, event.currentTarget.value);
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                event.currentTarget.blur();
              } else if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                cancelEventValueEditRef.current = true;
                setEventValueDraft(String(selectedEventValue));
                event.currentTarget.blur();
              }
            }}
          />}
          {laneType === "pitch_bend" && <output className="piano-pitch-current" aria-live="polite">
            {selectedEventValue === null ? "—" : `raw ${selectedEventValue}`}
          </output>}
        </div>

        {laneType === "pitch_bend" && <div className="piano-pitch-axis" aria-hidden="true"><span>+{activePitchBendRange} st</span><span>0</span><span>−{activePitchBendRange} st</span></div>}

        {/* Right timeline grid area */}
        <div
          className="cc-timeline-wrapper"
          ref={ccTimelineContainerRef}
          onScroll={handleCcScroll}
          onMouseDown={handleCcMouseDown}
          onMouseMove={handleCcMouseMove}
          onMouseUp={handleCcMouseUp}
          onMouseLeave={handleCcMouseUp}
          onDoubleClick={handleCcDoubleClick}
          style={{
            overflowX: "auto",
            overflowY: "hidden",
            flexGrow: 1,
            height: "100%",
            position: "relative",
          }}
        >
          <div
            className={`cc-event-area${laneType === "pitch_bend" ? " pitch-bend-area" : ""}`}
            style={{
              width: `${tickToX(totalTicks, zoomX) + 100}px`,
              height: "100%",
              position: "relative",
            }}
          >
            {/* Grid vertical lines in CC lane */}
            <div style={{ position: "absolute", top: 0, bottom: 0, left: 0, right: 0, pointerEvents: "none" }}>
              {visibleGridLines.map((line, idx) => (
                <div
                  key={idx}
                  className={`grid-v-line ${line.isBar ? "bar-line" : "beat-line"}`}
                  style={{
                    left: `${line.x}px`,
                    position: "absolute",
                    height: "100%",
                    borderLeft: line.isBar ? "1px solid var(--line)" : "1px solid var(--line-soft)",
                  }}
                />
              ))}
            </div>

            {/* PitchBend Center Line Reference */}
            {laneType === "pitch_bend" && (
              <div
                style={{
                  position: "absolute",
                  left: 0,
                  right: 0,
                  top: `${eventToY(8192)}px`,
                  height: "1px",
                  borderTop: "1px solid var(--piano-expression-center)",
                  pointerEvents: "none",
                }}
              />
            )}

            {/* SVG Overlay to render connections */}
            <svg
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                width: "100%",
                height: `${ccLaneHeight}px`,
                pointerEvents: "none",
              }}
            >
              {/* Draw connections as staircase/hold lines */}
              {(() => {
                const sorted = [...activeEvents].sort((a, b) => a.ev.at - b.ev.at);
                if (sorted.length === 0) return null;

                const startX = tickToX(sorted[0].ev.at - localStartTick + activeOffset, zoomX);
                const startVal = draggedEvents?.[sorted[0].index]
                  ? draggedEvents[sorted[0].index].value
                  : getEventValue(sorted[0].ev.kind);
                const startY = eventToY(startVal);

                let pathData = `M ${tickToX(activeOffset, zoomX)} ${startY} L ${startX} ${startY}`;

                for (let i = 0; i < sorted.length; i++) {
                  const curr = sorted[i];
                  const currX = tickToX(curr.ev.at - localStartTick + activeOffset, zoomX);
                  const currVal = draggedEvents?.[curr.index]
                    ? draggedEvents[curr.index].value
                    : getEventValue(curr.ev.kind);
                  const currY = eventToY(currVal);

                  const prevVal = i > 0 ? (draggedEvents?.[sorted[i-1].index] ? draggedEvents[sorted[i-1].index].value : getEventValue(sorted[i-1].ev.kind)) : startVal;
                  const prevY = eventToY(prevVal);
                  pathData += ` L ${currX} ${prevY} L ${currX} ${currY}`;

                  if (i === sorted.length - 1) {
                    const endX = tickToX(multiRegion ? activeOffset + clipLen : totalTicks, zoomX);
                    pathData += ` L ${endX} ${currY}`;
                  }
                }

                return (
                  <path
                    d={pathData}
                    fill="none"
                    stroke="var(--piano-expression-stroke)"
                    strokeWidth="2"
                  />
                );
              })()}
            </svg>

            {/* Render events as draggable circles */}
            {activeEvents.map(({ ev, index }) => {
              const dragInfo = draggedEvents?.[index];
              const at = dragInfo ? dragInfo.at : ev.at - localStartTick;
              const val = dragInfo ? dragInfo.value : getEventValue(ev.kind);

              const cx = tickToX(at + activeOffset, zoomX);
              const cy = eventToY(val);
              const isSelected = selectedEventIndices.includes(index);

              return (
                <div
                  key={index}
                  className={`cc-event-node ${isSelected ? "selected" : ""}`}
                  style={{
                    position: "absolute",
                    left: `${cx - 5}px`,
                    top: `${cy - 5}px`,
                    width: "10px",
                    height: "10px",
                    borderRadius: "50%",
                    backgroundColor: isSelected ? "var(--piano-expression-selected)" : "var(--piano-expression-stroke)",
                    border: "1.5px solid var(--surface-1)",
                    boxShadow: "0 1px 2px var(--shadow-color)",
                    cursor: "pointer",
                    zIndex: 10,
                  }}
                  title={`${laneType} at ${at}: ${val}`}
                />
              );
            })}

            {/* Hover values or labels */}
            {laneType !== "pitch_bend" && <div style={{ position: "absolute", bottom: "2px", left: "8px", fontSize: "9px", color: "var(--text-secondary)", pointerEvents: "none" }}>
              {t("piano.laneLabelCc", { n: ccNumber })}
            </div>}
          </div>
        </div>
        </div>
      </div>
      </div>
    </section>
  );

}, (previous, next) => {
  const keys = Object.keys(previous) as (keyof Omit<PianoRollProps, "playheadSample">)[];
  return keys.length === Object.keys(next).length && keys.every((key) => previous[key] === next[key]);
});

export function PianoRoll({ playheadSample, ...props }: PianoRollProps) {
  const playheadStoreRef = useRef<PlayheadStore | null>(null);
  if (!playheadStoreRef.current) playheadStoreRef.current = { sample: playheadSample, subscribers: new Set() };
  const playheadStore = playheadStoreRef.current;
  const applyRef = useRef(props.onApplyBatch);
  applyRef.current = props.onApplyBatch;
  const auditionRef = useRef(props.onAudition);
  auditionRef.current = props.onAudition;
  const snapRef = useRef(props.onSnapModeChange);
  snapRef.current = props.onSnapModeChange;
  const onApplyBatch = useCallback((batch: Batch) => applyRef.current(batch), []);
  const onAudition = useCallback((note: number, velocity?: number, clipId?: string) => clipId === undefined
    ? auditionRef.current?.(note, velocity) : auditionRef.current?.(note, velocity, clipId), []);
  const onSnapModeChange = useCallback((mode: SnapMode) => snapRef.current(mode), []);
  useEffect(() => {
    if (playheadStore.sample === playheadSample) return;
    playheadStore.sample = playheadSample;
    playheadStore.subscribers.forEach((listener) => listener());
  }, [playheadSample, playheadStore]);
  return <PianoRollBody {...props} onApplyBatch={onApplyBatch} onAudition={onAudition}
    onSnapModeChange={onSnapModeChange} playheadStore={playheadStore} />;
}
