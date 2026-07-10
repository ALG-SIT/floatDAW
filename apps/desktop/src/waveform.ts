import type { PeakData } from "./renderer";

export const MAX_PEAK_BINS = 8_192;

export interface PeakQueryPlan {
  startFrame: number;
  endFrame: number;
  bins: number;
}

export interface WaveformColumn {
  x: number;
  width: number;
  min: number;
  max: number;
}

/** Builds the one-cache-entry/full-source-range query invariant. */
export function peakQueryPlan(
  sourceStart: number,
  sourceLength: number,
  clipWidthCss: number,
): PeakQueryPlan | null {
  if (!Number.isSafeInteger(sourceStart) || !Number.isSafeInteger(sourceLength)
    || sourceStart < 0 || sourceLength <= 0 || clipWidthCss <= 0) return null;
  return {
    startFrame: sourceStart,
    endFrame: sourceStart + sourceLength,
    bins: Math.max(4, Math.min(MAX_PEAK_BINS, Math.ceil(clipWidthCss / 2))),
  };
}

/**
 * Maps cached source peaks to bounded screen columns. Work and quad use are bounded
 * by the visible pixel width, regardless of clip duration, zoom, scroll, or stretch.
 */
export function visibleWaveformColumns(
  peak: PeakData,
  sourceStart: number,
  sourceLength: number,
  fullX: number,
  fullW: number,
  visibleStartX: number,
  visibleEndX: number,
  maxColumns = Number.POSITIVE_INFINITY,
): WaveformColumn[] {
  if (peak.bins <= 0 || peak.data.length !== peak.bins * 2 || sourceLength <= 0
    || fullW <= 0 || peak.endFrame <= peak.startFrame) return [];
  const pixelsPerSourceFrame = fullW / sourceLength;
  const peakX = fullX + (peak.startFrame - sourceStart) * pixelsPerSourceFrame;
  const peakW = (peak.endFrame - peak.startFrame) * pixelsPerSourceFrame;
  const left = Math.max(visibleStartX, peakX);
  const right = Math.min(visibleEndX, peakX + peakW);
  if (right <= left) return [];

  const firstColumn = Math.floor(left);
  const lastColumn = Math.ceil(right);
  const columnStride = Math.max(1, Math.ceil((lastColumn - firstColumn) / maxColumns));
  const columns: WaveformColumn[] = [];
  for (let x = firstColumn; x < lastColumn; x += columnStride) {
    const columnLeft = Math.max(left, x);
    const columnRight = Math.min(right, x + columnStride);
    const firstBin = Math.max(0, Math.floor(((columnLeft - peakX) / peakW) * peak.bins));
    const lastBin = Math.min(peak.bins, Math.max(firstBin + 1,
      Math.ceil(((columnRight - peakX) / peakW) * peak.bins)));
    let min = Number.POSITIVE_INFINITY;
    let max = Number.NEGATIVE_INFINITY;
    for (let bin = firstBin; bin < lastBin; bin++) {
      min = Math.min(min, peak.data[bin * 2]);
      max = Math.max(max, peak.data[bin * 2 + 1]);
    }
    if (Number.isFinite(min) && Number.isFinite(max)) {
      columns.push({ x: columnLeft, width: Math.max(0.5, columnRight - columnLeft), min, max });
    }
  }
  return columns;
}
