import type { ClipDetail, ClipPlacement, DurationValue, MeterSegment, MidiNote, TempoChange, TrackDetail } from "./types";

export const TICKS_PER_QUARTER = 960_000;

/** Display resolution for musical positions: 960 pulses per quarter note. */
export const DISPLAY_PPQ = 960;

/** Formats an absolute musical tick position as `bar.beat.pulse` (4/4, 1-based bars and beats). */
export function formatTickPosition(tick: number, beatsPerBar = 4): string {
  const safe = Math.max(0, Math.round(tick));
  const beatIndex = Math.floor(safe / TICKS_PER_QUARTER);
  const bar = Math.floor(beatIndex / beatsPerBar) + 1;
  const beat = (beatIndex % beatsPerBar) + 1;
  return `${bar}.${beat}.${formatMusicalTick(safe - beatIndex * TICKS_PER_QUARTER)}`;
}

/** Formats a musical tick duration as beats with three decimals (e.g. `8.000 beats`). */
export function formatTickDuration(tick: number): string {
  const beats = Math.max(0, tick) / TICKS_PER_QUARTER;
  return `${beats.toFixed(3)} beats`;
}

/** Formats a canonical tick offset (0 ≤ tick < TICKS_PER_QUARTER) as a zero-padded 960 PPQ pulse. */
export function formatMusicalTick(tick: number): string {
  const pulses = Math.floor(Math.max(0, tick) / (TICKS_PER_QUARTER / DISPLAY_PPQ));
  return String(Math.min(DISPLAY_PPQ - 1, pulses)).padStart(3, "0");
}

/** Describes one clip rectangle in timeline coordinates. */
export interface ClipRect {
  clipId: string;
  trackIndex: number;
  startSample: number;
  endSample: number;
  mediaId: string | null;
}

/** Pixel geometry for a clip, including its unclipped timeline bounds. */
export interface ClipPixelRect {
  x: number;
  w: number;
  y: number;
  h: number;
  /** Clip start before clamping to the viewport. */
  fullX: number;
  /** Clip width before clamping to the viewport. */
  fullW: number;
}

/** Viewport in sample space. */
export interface Viewport {
  /** Leftmost visible sample. */
  startSample: number;
  /** Rightmost visible sample (exclusive). */
  endSample: number;
  /** Canvas width in physical pixels. */
  widthPx: number;
  /** Canvas height in physical pixels. */
  heightPx: number;
  /** Number of tracks visible. */
  trackCount: number;
  /** Height per track lane in physical pixels. */
  laneHeightPx: number;
  /** Samples per project second (project sample rate). */
  sampleRate: number;
  /** Tempo at musical origin, used when no map is supplied. */
  tempoBpm: number;
  /** Canonical piecewise-constant tempo map. */
  tempoChanges?: TempoChange[];
  /** Canonical meter projection supplied by Core. */
  meterSegments?: MeterSegment[];
  /** Ratio between physical canvas pixels and CSS pixels. */
  dpr: number;
}

function normalizedMeterSegments(segments?: MeterSegment[]): MeterSegment[] {
  const source = segments?.length ? segments : [{
    id: "default", start_beat: 0, time_signature: { numerator: 4, denominator: 4 },
  }];
  const normalized = [...source].sort((a, b) => a.start_beat - b.start_beat);
  return normalized.filter((segment, index) => index === normalized.length - 1
    || segment.start_beat !== normalized[index + 1].start_beat);
}

function meterBarLengthTicks(segment: MeterSegment): number {
  return meterBeatLengthTicks(segment) * segment.time_signature.numerator;
}

function meterBeatLengthTicks(segment: MeterSegment): number {
  return TICKS_PER_QUARTER * 4 / segment.time_signature.denominator;
}

/** Length of a notated beat (an eighth in 3/8, for example). */
export function meterBeatTicksAt(tick: number, segments?: MeterSegment[]): number {
  const map = normalizedMeterSegments(segments);
  return meterBeatLengthTicks(map[meterSegmentIndexAt(tick, map)]);
}

/** One-based starts of explicit beat groups, excluding the bar start. */
export function meterGroupStartsAt(tick: number, segments?: MeterSegment[]): number[] {
  const map = normalizedMeterSegments(segments);
  const groups = map[meterSegmentIndexAt(tick, map)].time_signature.beat_groups ?? [];
  const starts: number[] = [];
  let beat = 1;
  for (let i = 0; i + 1 < groups.length; i++) {
    beat += groups[i];
    starts.push(beat);
  }
  return starts;
}

function barsBeforeMeterSegment(index: number, map: MeterSegment[]): number {
  let bars = 0;
  for (let candidate = 0; candidate < index; candidate++) {
    const segment = map[candidate];
    const next = map[candidate + 1];
    bars += Math.ceil((next.start_beat - segment.start_beat) / meterBarLengthTicks(segment));
  }
  return bars;
}

/** Converts a one-based fractional bar position to a BeatTick using the project meter map. */
export function barPositionToTick(barPosition: number, segments?: MeterSegment[]): number {
  if (!Number.isFinite(barPosition) || barPosition < 1) return 0;
  const map = normalizedMeterSegments(segments);
  let barsBefore = 0;
  for (let index = 0; index < map.length; index++) {
    const segment = map[index];
    const next = map[index + 1];
    const barTicks = meterBarLengthTicks(segment);
    const segmentBars = next ? Math.ceil((next.start_beat - segment.start_beat) / barTicks) : Infinity;
    const localPosition = barPosition - barsBefore - 1;
    if (!next || localPosition < segmentBars) {
      const localBar = Math.floor(Math.max(0, localPosition));
      const fraction = Math.max(0, localPosition - localBar);
      const tick = segment.start_beat + localBar * barTicks;
      const availableTicks = next ? Math.min(barTicks, Math.max(0, next.start_beat - tick)) : barTicks;
      return Math.min(next?.start_beat ?? Infinity, tick + fraction * availableTicks);
    }
    barsBefore += segmentBars;
  }
  return 0;
}

/** Converts a BeatTick to its one-based fractional bar position across partial bars and meter changes. */
export function tickToBarPosition(tick: number, segments?: MeterSegment[]): number {
  const map = normalizedMeterSegments(segments);
  const normalizedTick = Math.max(0, tick);
  const index = meterSegmentIndexAt(normalizedTick, map);
  const segment = map[index];
  const barTicks = meterBarLengthTicks(segment);
  const local = normalizedTick - segment.start_beat;
  const localBar = Math.floor(local / barTicks);
  const barStart = segment.start_beat + localBar * barTicks;
  const next = map[index + 1];
  const availableTicks = next ? Math.min(barTicks, next.start_beat - barStart) : barTicks;
  const fraction = availableTicks > 0 ? (normalizedTick - barStart) / availableTicks : 0;
  return barsBeforeMeterSegment(index, map) + localBar + 1 + fraction;
}

function meterSegmentIndexAt(tick: number, map: MeterSegment[]): number {
  let index = 0;
  for (let candidate = 1; candidate < map.length; candidate++) {
    if (map[candidate].start_beat > tick) break;
    index = candidate;
  }
  return index;
}

/** Returns the closest canonical bar boundary; every meter change starts a new bar. */
export function nearestBarTick(tick: number, segments?: MeterSegment[]): number {
  const map = normalizedMeterSegments(segments);
  const index = meterSegmentIndexAt(tick, map);
  const segment = map[index];
  const barTicks = meterBarLengthTicks(segment);
  const local = Math.round((tick - segment.start_beat) / barTicks);
  const candidate = Math.max(segment.start_beat, segment.start_beat + local * barTicks);
  const next = map[index + 1]?.start_beat;
  if (next !== undefined && candidate > next) return next;
  return Math.max(0, candidate);
}

/** Formats a project tick using the meter section active at that tick. */
export function meterPosition(tick: number, segments?: MeterSegment[]): { bar: number; beat: number; isBar: boolean } {
  const map = normalizedMeterSegments(segments);
  const index = meterSegmentIndexAt(tick, map);
  const precedingBars = barsBeforeMeterSegment(index, map);
  const segment = map[index];
  const beatTicks = TICKS_PER_QUARTER * 4 / segment.time_signature.denominator;
  const barTicks = meterBarLengthTicks(segment);
  const local = Math.max(0, tick - segment.start_beat);
  return {
    bar: precedingBars + Math.floor(local / barTicks) + 1,
    beat: Math.floor((local % barTicks) / beatTicks) + 1,
    isBar: local % barTicks === 0,
  };
}

/** Shared vertical inset of the clip body, in CSS pixels. */
export const CLIP_BODY_INSET_PX = 2;

/** Shared height of the DOM clip title; the canvas note preview starts below it. */
export const CLIP_TITLE_HEIGHT_PX = 16;

export interface PeakData {
  /** Interleaved [min, max] f32 pairs; length == bins * 2. */
  data: Float32Array;
  bins: number;
  /** Source-frame range represented by this data. */
  startFrame: number;
  endFrame: number;
  /** Media identity prevents a relink/replacement from reusing stale samples. */
  mediaId: string;
}

export interface TimelineRenderer {
  /** Resize the canvas to new physical dimensions. */
  resize(widthPx: number, heightPx: number): void;

  /** Render one frame. */
  draw(
    viewport: Viewport,
    tracks: TrackDetail[],
    selectedClipIds: ReadonlySet<string>,
    peaks: Map<string, PeakData>,
    loopEnabled: boolean,
    loopStart: number,
    loopEnd: number,
  ): void;

  /** Supply freshly loaded peak data for one media asset. */
  updatePeaks(mediaId: string, peaks: PeakData): void;

  /** Drops cached peak buffers, forcing lazy reload for visible media. */
  clearPeaks(): void;

  /** Called once when the renderer is no longer needed. */
  destroy(): void;
}

/** Maps a sample offset to a canvas x pixel given a viewport. */
export function sampleToX(sample: number, vp: Viewport): number {
  const range = vp.endSample - vp.startSample;
  return ((sample - vp.startSample) / range) * vp.widthPx;
}

/** Maps a canvas x pixel to a sample offset given a viewport. */
export function xToSample(x: number, vp: Viewport): number {
  const range = vp.endSample - vp.startSample;
  return vp.startSample + (x / vp.widthPx) * range;
}

/** Converts a ClipDetail to pixel start/end within the viewport. */
export function clipToPixels(
  clip: ClipDetail,
  trackIndex: number,
  vp: Viewport,
): ClipPixelRect | null {
  const startSample = placementToSample(clip.placement, vp);
  if (startSample === null) return null;
  const endSample = extentEndSample(clip, startSample, vp);
  if (endSample === null) return null;
  const x = sampleToX(startSample, vp);
  const x2 = sampleToX(endSample, vp);
  if (x2 < 0 || x > vp.widthPx) return null; // off-screen
  return {
    x: Math.max(0, x),
    w: Math.min(vp.widthPx, x2) - Math.max(0, x),
    y: trackIndex * vp.laneHeightPx,
    h: vp.laneHeightPx,
    fullX: x,
    fullW: x2 - x,
  };
}

function placementToSample(
  placement: ClipDetail["placement"],
  vp: Viewport,
): number | null {
  return placement.type === "absolute" ? placement.start : beatTickToSample(placement.start, vp);
}

function extentEndSample(
  clip: ClipDetail,
  startSample: number,
  vp: Viewport,
): number | null {
  if (clip.extent.type === "samples") return startSample + clip.extent.len;
  const startBeat = clip.placement.type === "musical"
    ? clip.placement.start
    : sampleToBeatTick(startSample, vp);
  return beatTickToSample(startBeat + clip.extent.len, vp);
}

// --- Clip timebase boundary -------------------------------------------------
// Clips carry either absolute (sample) or musical (canonical tick) placement and
// extent. Every UI geometry and editing calculation works in timeline samples;
// these helpers are the only place where a clip's own timebase is entered or
// left, so no other module reimplements the conversion.

/** Timeline sample of a clip's start, whatever timebase the clip uses. */
export function clipStartSample(clip: ClipDetail, vp: Viewport): number {
  return placementToSample(clip.placement, vp) ?? 0;
}

/** Timeline sample of a clip's end (exclusive). */
export function clipEndSample(clip: ClipDetail, vp: Viewport): number {
  const start = clipStartSample(clip, vp);
  return extentEndSample(clip, start, vp) ?? start;
}

/** Clip length measured on the timeline in samples. */
export function clipLengthSamples(clip: ClipDetail, vp: Viewport): number {
  return Math.max(0, clipEndSample(clip, vp) - clipStartSample(clip, vp));
}

/**
 * Exact musical tick of a clip's start.
 *
 * For a musical placement this is the stored tick itself: converting to samples
 * and back rounds, and at 120 BPM / 48 kHz one sample is 40 ticks, so a
 * round-tripped anchor drifts the endpoints of any length derived from it.
 */
export function clipStartTick(clip: ClipDetail, vp: Viewport): number {
  return clip.placement.type === "musical"
    ? clip.placement.start
    : sampleToBeatTick(clip.placement.start, vp);
}

/** Exact musical tick of a clip's end (exclusive). */
export function clipEndTick(clip: ClipDetail, vp: Viewport): number {
  if (clip.extent.type === "musical") return clipStartTick(clip, vp) + clip.extent.len;
  return sampleToBeatTick(clipEndSample(clip, vp), vp);
}

/** Projects a MIDI note's clip-local tick range onto the project sample timeline. */
export function midiNoteSampleRange(
  clip: ClipDetail,
  note: MidiNote,
  vp: Viewport,
): { start: number; end: number } {
  const clipStart = clipStartTick(clip, vp);
  const localStart = clip.content.type === "midi" ? clip.content.value.local_start : 0;
  const noteStart = clipStart + note.start - localStart;
  return {
    start: beatTickToSample(noteStart, vp),
    end: beatTickToSample(noteStart + note.len, vp),
  };
}

/** Projects a MIDI note's endpoints directly to timeline canvas coordinates. */
export function midiNotePixelRange(
  clip: ClipDetail,
  note: MidiNote,
  vp: Viewport,
): { start: number; end: number } {
  const range = midiNoteSampleRange(clip, note, vp);
  return { start: sampleToX(range.start, vp), end: sampleToX(range.end, vp) };
}

/** Expresses a timeline sample position in `clip`'s own placement timebase. */
export function placementAtSample(
  sample: number,
  clip: ClipDetail,
  vp: Viewport,
): ClipPlacement {
  const clamped = Math.max(0, sample);
  if (clip.placement.type === "absolute") {
    return { type: "absolute", start: Math.round(clamped) };
  }
  return { type: "musical", start: Math.max(0, Math.round(sampleToBeatTick(clamped, vp))) };
}

/**
 * Expresses a timeline-sample duration in `clip`'s own extent domain.
 * Musical extents are anchored at `anchorSample` because tempo changes make the
 * tick-per-sample ratio position dependent.
 */
export function durationFromSamples(
  lengthSamples: number,
  anchorSample: number,
  clip: ClipDetail,
  vp: Viewport,
  anchorTick?: number,
): DurationValue {
  const len = Math.max(0, lengthSamples);
  if (clip.extent.type === "samples") {
    return { type: "samples", value: Math.max(1, Math.round(len)) };
  }
  // Pass `anchorTick` whenever the exact tick is known (e.g. the clip's own
  // start): deriving it from a rounded sample position drifts the endpoint.
  const startTick = anchorTick ?? sampleToBeatTick(Math.max(0, anchorSample), vp);
  const endTick = sampleToBeatTick(Math.max(0, anchorSample + len), vp);
  return { type: "musical", value: Math.max(1, Math.round(endTick - startTick)) };
}

function normalizedTempoChanges(vp: Pick<Viewport, "tempoBpm" | "tempoChanges">): TempoChange[] {
  return vp.tempoChanges?.length
    ? vp.tempoChanges
    : [{ id: "origin", start_beat: 0, start_sample: 0, bpm: vp.tempoBpm, curve: "constant" }];
}

/** Canonical-anchors piecewise musical-to-sample conversion used for UI geometry. */
export function beatTickToSample(tick: number, vp: Viewport): number {
  const changes = normalizedTempoChanges(vp);
  let segment = changes[0];
  for (const candidate of changes) {
    if (candidate.start_beat > tick) break;
    segment = candidate;
  }
  return Math.round(
    segment.start_sample
      + ((tick - segment.start_beat) * vp.sampleRate * 60) / (segment.bpm * TICKS_PER_QUARTER),
  );
}

/** Canonical-anchors piecewise sample-to-musical conversion used for UI edits and labels. */
export function sampleToBeatTick(sample: number, vp: Pick<Viewport, "sampleRate" | "tempoBpm" | "tempoChanges">): number {
  const changes = normalizedTempoChanges(vp);
  let segment = changes[0];
  for (const candidate of changes) {
    if (candidate.start_sample > sample) break;
    segment = candidate;
  }
  return Math.round(
    segment.start_beat
      + ((sample - segment.start_sample) * segment.bpm * TICKS_PER_QUARTER)
        / (vp.sampleRate * 60),
  );
}
