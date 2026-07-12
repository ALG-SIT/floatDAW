import type { ClipDetail, TrackDetail } from "./types";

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
  /** Constant project tempo used by the musical ruler. */
  tempoBpm: number;
  /** Ratio between physical canvas pixels and CSS pixels. */
  dpr: number;
}

export interface PeakData {
  /** Interleaved [min, max] f32 pairs; length == bins * 2. */
  data: Float32Array;
  bins: number;
  /** Source-frame range represented by this data. */
  startFrame: number;
  endFrame: number;
}

export interface TimelineRenderer {
  /** Resize the canvas to new physical dimensions. */
  resize(widthPx: number, heightPx: number): void;

  /** Render one frame. */
  draw(
    viewport: Viewport,
    tracks: TrackDetail[],
    selectedClipIds: ReadonlySet<string>,
    playheadSample: number,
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
  const startSample = placementToSample(clip.placement, vp.sampleRate);
  const lenSample = extentToSamples(clip.extent, vp.sampleRate);
  if (startSample === null || lenSample === null) return null;
  const endSample = startSample + lenSample;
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
  _sampleRate: number,
): number | null {
  // Both absolute and musical placements are stored as sample-domain integers in Phase 0.
  // BeatTick/SampleTime are transparent i64 values.
  return placement.start;
}

function extentToSamples(
  extent: ClipDetail["extent"],
  _sampleRate: number,
): number | null {
  return extent.len;
}
