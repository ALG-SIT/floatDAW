import type { PeakData } from "./renderer";

export const MAX_PEAK_BINS = 8_192;

export interface PeakQueryPlan {
  startFrame: number;
  endFrame: number;
  bins: number;
  visibleStartFrame: number;
  visibleEndFrame: number;
  visibleBins: number;
}

export interface WaveformColumn {
  x: number;
  width: number;
  min: number;
  max: number;
}

/** Builds a peak query for the visible source segment plus a scroll-stable overscan. */
export function peakQueryPlan(
  sourceStart: number,
  sourceLength: number,
  fullX: number,
  fullW: number,
  viewportWidthPx: number,
  devicePixelRatio = 1,
  overscanCss = 128,
): PeakQueryPlan | null {
  if (!Number.isSafeInteger(sourceStart) || !Number.isSafeInteger(sourceLength)
    || !Number.isSafeInteger(sourceStart + sourceLength) || sourceStart < 0 || sourceLength <= 0
    || !Number.isFinite(fullX) || !Number.isFinite(fullW) || fullW <= 0
    || !Number.isFinite(viewportWidthPx) || viewportWidthPx <= 0
    || !Number.isFinite(devicePixelRatio) || devicePixelRatio <= 0
    || !Number.isFinite(overscanCss) || overscanCss < 0) return null;
  const clipEndX = fullX + fullW;
  const visibleStartX = Math.max(0, fullX);
  const visibleEndX = Math.min(viewportWidthPx, clipEndX);
  if (visibleEndX <= visibleStartX) return null;
  const overscanPx = overscanCss * devicePixelRatio;
  const queryStartX = Math.max(fullX, visibleStartX - overscanPx);
  const queryEndX = Math.min(clipEndX, visibleEndX + overscanPx);
  const frameAt = (x: number) => sourceStart + ((x - fullX) / fullW) * sourceLength;
  const sourceEnd = sourceStart + sourceLength;
  const visibleStartFrame = Math.max(sourceStart, Math.floor(frameAt(visibleStartX)));
  const visibleEndFrame = Math.min(sourceEnd, Math.ceil(frameAt(visibleEndX)));
  const startFrame = Math.max(sourceStart, Math.floor(frameAt(queryStartX)));
  const endFrame = Math.min(sourceEnd, Math.ceil(frameAt(queryEndX)));
  if (endFrame <= startFrame || visibleEndFrame <= visibleStartFrame) return null;
  const queryPixelWidth = queryEndX - queryStartX;
  return {
    startFrame,
    endFrame,
    // One bin per physical pixel keeps the visible portion crisp. A bounded
    // overscan means small scrolls reuse the same cache entry.
    bins: Math.max(4, Math.min(MAX_PEAK_BINS, Math.ceil(queryPixelWidth))),
    visibleStartFrame,
    visibleEndFrame,
    visibleBins: Math.max(1, Math.ceil(visibleEndX - visibleStartX)),
  };
}

/** Queries one complete source pass at the resolution used by a repeated clip. */
export function loopedPeakQueryPlan(
  sourceStart: number,
  sourceLength: number,
  periodWidthPx: number,
): PeakQueryPlan | null {
  if (!Number.isSafeInteger(sourceStart) || !Number.isSafeInteger(sourceLength)
    || !Number.isSafeInteger(sourceStart + sourceLength) || sourceStart < 0 || sourceLength <= 0
    || !Number.isFinite(periodWidthPx) || periodWidthPx <= 0) return null;
  const bins = Math.max(4, Math.min(MAX_PEAK_BINS, Math.ceil(periodWidthPx)));
  return {
    startFrame: sourceStart,
    endFrame: sourceStart + sourceLength,
    bins,
    visibleStartFrame: sourceStart,
    visibleEndFrame: sourceStart + sourceLength,
    visibleBins: bins,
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
