import {
  beatTickToSample, clipEndSample, clipEndTick, clipStartSample, clipStartTick,
  durationFromSamples, placementAtSample, sampleToBeatTick, type Viewport,
} from "./renderer";
import type { ClipDetail, MidiNote } from "./types";

export type ClipEdge = "trim-start" | "trim-end" | "loop-end";

/** All window fields use the extent domain, not necessarily the placement domain. */
function sampleAt(clip: ClipDetail, distance: number, vp: Viewport) {
  return clip.extent.type === "musical"
    ? beatTickToSample(clipStartTick(clip, vp) + distance, vp)
    : clipStartSample(clip, vp) + distance;
}

/** Full passes intersecting the viewport. A clipped first pass retains its phase. */
export function repeatPasses(clip: ClipDetail, vp: Viewport) {
  const passes: { start: number; end: number }[] = [];
  const window = clip.region_window;
  if (!window?.period || window.period <= 0) return passes;
  const { period, offset } = window;
  const visible = clip.extent.type === "musical"
    ? sampleToBeatTick(vp.startSample, vp) - clipStartTick(clip, vp)
    : vp.startSample - clipStartSample(clip, vp);
  const first = Math.max(0, Math.floor((offset + Math.max(0, visible)) / period));
  // At song zoom, thin dense marks across the viewport rather than dropping
  // every pass to the right of the first 512.
  const visibleEnd = clip.extent.type === "musical"
    ? sampleToBeatTick(vp.endSample, vp) - clipStartTick(clip, vp)
    : vp.endSample - clipStartSample(clip, vp);
  const count = Math.ceil((offset + Math.min(visibleEnd, clip.extent.len)) / period) - first;
  const step = Math.max(1, Math.ceil(count / 512));
  for (let i = 0; i < count; i += step) {
    const distance = (first + i) * period - offset;
    if (distance >= clip.extent.len) break;
    const start = sampleAt(clip, distance, vp);
    if (start >= vp.endSample) break;
    const end = sampleAt(clip, distance + period, vp);
    if (end > start) passes.push({ start, end });
  }
  return passes;
}

export function repeatBoundaries(clip: ClipDetail, vp: Viewport) {
  if (!clip.region_window?.period) return [];
  const start = clipStartSample(clip, vp);
  return repeatPasses(clip, vp).map(pass => pass.start).filter(at => at > start && at >= vp.startSample);
}

/** Share the snapped, clamped endpoints between the preview and the command. */
export function edgeEdit(clip: ClipDetail, kind: ClipEdge, delta: number, snap: (s: number) => number, vp: Viewport) {
  const start = clipStartSample(clip, vp);
  const end = clipEndSample(clip, vp);
  const left = kind === "trim-start";
  const from = left ? Math.max(0, Math.min(end - 1, snap(start + delta))) : start;
  const to = left ? end : Math.max(start + 1, snap(end + delta));
  if (from === start && to === end) return null;
  const length = durationFromSamples(to - from, from, clip, vp, left ? undefined : clipStartTick(clip, vp));
  if (left && length.type === "musical") length.value = Math.max(1, clipEndTick(clip, vp) - sampleToBeatTick(from, vp));
  const old = clip.extent.len;
  const window = clip.region_window;
  const audio = clip.content.type === "audio" ? clip.content.value : null;
  let limited = false;
  if (audio && kind !== "loop-end") {
    // No media length is available beyond the recorded source. Legacy looped
    // audio without an upper bound retains its unbounded right edge.
    const original = clip.extent.type === "samples" && audio.stretch.type === "none" ? audio.source_len : old;
    const limit = left ? old + (window?.extend_left ?? 0)
      : window?.max_length ?? (audio.looped ? Infinity : original);
    limited = length.value > limit;
    if (limited) length.value = limit;
  }
  if (kind === "loop-end" && window?.period && window.offset < 0) {
    length.value = Math.max(length.value, 1 - window.offset);
  }
  const shift = left ? old - length.value : 0;
  const preview: ClipDetail = {
    ...clip,
    placement: !left ? clip.placement : clip.placement.type === "musical" && length.type === "musical"
      ? { type: "musical", start: clip.placement.start + shift } : placementAtSample(sampleAt(clip, shift, vp), clip, vp),
    extent: { type: length.type, len: length.value },
  };
  if (window) preview.region_window = { ...window, offset: window.offset + shift };
  if (kind === "loop-end" && !window?.period && !audio?.looped) {
    preview.region_window = { period: old, offset: 0, extend_left: null, max_length: null };
  }
  if (left && clip.content.type === "midi") {
    const offset = clipStartTick(preview, vp) - clipStartTick(clip, vp);
    preview.content = { type: "midi", value: { ...clip.content.value, local_start: clip.content.value.local_start + offset } };
  }
  if (audio && !audio.looped && old > 0) {
    const ratio = clip.extent.type === "samples" && audio.stretch.type === "none" ? 1 : audio.source_len / old;
    const selected = kind === "loop-end" ? old : length.value;
    const offset = clip.reversed ? old - shift - selected : shift;
    preview.content = { type: "audio", value: { ...audio,
      source_start: Math.max(0, audio.source_start + Math.round(offset * ratio)),
      source_len: Math.max(1, Math.round(selected * ratio)), looped: kind === "loop-end",
    } };
  }
  return { length, preview, limited };
}

/** Rust sends projected notes. Keep complete passes intact and replace only
 * the trailing partial pass and extension from one visible source cycle. */
export function repeatPreview(source: ClipDetail, preview: ClipDetail, vp: Viewport): ClipDetail {
  const window = preview.region_window;
  if (source.content.type !== "midi" || !window?.period || preview.extent.len <= source.extent.len) return preview;
  const { offset, period } = window;
  const local = source.content.value.local_start;
  const noteAt = (distance: number) => local + (source.extent.type === "musical" ? distance
    : sampleToBeatTick(sampleAt(source, distance, vp), vp) - clipStartTick(source, vp));
  const first = Math.max(0, Math.ceil(offset / period)) * period - offset;
  const full = Math.floor((source.extent.len - first) / period);
  // Never infer hidden notes from an incomplete cycle.
  if (full < 1) return preview;
  const begin = noteAt(first), stop = noteAt(first + period);
  const tail = first + full * period;
  const cutoff = noteAt(tail);
  const notes: MidiNote[] = [];
  const template: MidiNote[] = [];
  for (const note of source.content.value.notes) {
    if (note.start < cutoff) notes.push(note);
    const a = Math.max(begin, note.start), b = Math.min(stop, note.start + note.len);
    if (b > a) template.push({ ...note, start: a - begin, len: b - a });
  }
  for (let i = 0; i < 512 && notes.length < 8192; i++) {
    const pass = tail + i * period;
    if (pass >= preview.extent.len) break;
    const at = noteAt(pass), end = noteAt(Math.min(pass + period, preview.extent.len));
    for (const note of template) {
      const start = at + note.start;
      if (start < end) notes.push({ ...note, start, len: Math.min(note.len, end - start) });
      if (notes.length >= 8192) break;
    }
  }
  return { ...preview, content: { type: "midi", value: { ...source.content.value, notes } } };
}
