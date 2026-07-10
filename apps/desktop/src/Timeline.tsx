import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  compatibleTrack,
  locateClips,
  pasteStartSamples,
  placementAt,
  projectEndSample,
  snapIntervalSamples,
  snapSample,
  type LocatedClip,
  type SnapMode,
} from "./arrangementEditing";
import { trackColor } from "./components/trackColors";
import { clipToPixels, xToSample, type PeakData, type Viewport } from "./renderer";
import type { Batch, ClipDetail, TrackDetail } from "./types";
import { WebGL2Renderer } from "./WebGL2Renderer";
import { peakQueryPlan } from "./waveform";

const LANE_HEIGHT_PX = 80;
const RULER_HEIGHT_PX = 24;
const MIN_TIMELINE_CONTENT_HEIGHT_PX = 360;
const RESIZE_EDGE_PX = 8;
const MIN_SAMPLES_PER_PIXEL = 1;
const MAX_SAMPLES_PER_PIXEL = 48_000 * 60;

interface Props {
  tracks: TrackDetail[];
  sampleRate: number;
  tempoBpm: number;
  revision: number;
  playheadSample: number;
  playing: boolean;
  selectedClipIds: ReadonlySet<string>;
  lastSelectedClipId: string | null;
  snapMode: SnapMode;
  onSnapModeChange: (mode: SnapMode) => void;
  onSelectionChange: (ids: Set<string>, lastId: string | null) => void;
  onApplyBatch: (batch: Batch) => void;
}

interface ViewState { startSample: number; samplesPerPixel: number }
interface PeakQueryResponse { data: number[]; start_frame: number; end_frame: number; clamped: boolean }
type DragKind = "move" | "trim-start" | "trim-end";
interface DragState {
  kind: DragKind;
  primary: LocatedClip;
  clips: LocatedClip[];
  pointerStartX: number;
  pointerStartY: number;
  deltaSamples: number;
  trackDelta: number;
  duplicate: boolean;
}
interface RubberBand { startX: number; startY: number; x: number; y: number }
interface MenuState { x: number; y: number; clipId: string | null }

export default function Timeline(props: Props) {
  const {
    tracks, sampleRate, tempoBpm, revision, playheadSample, playing,
    selectedClipIds, lastSelectedClipId, snapMode, onSnapModeChange,
    onSelectionChange, onApplyBatch,
  } = props;
  const glRef = useRef<HTMLCanvasElement>(null);
  const overlayRef = useRef<HTMLCanvasElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const rendererRef = useRef<WebGL2Renderer | null>(null);
  const peaksRef = useRef<Map<string, PeakData>>(new Map());
  const pendingPeaksRef = useRef<Set<string>>(new Set());
  const clipboardRef = useRef<LocatedClip[]>([]);
  const dragRef = useRef<DragState | null>(null);
  const seekingRef = useRef(false);
  const [view, setView] = useState<ViewState>({ startSample: 0, samplesPerPixel: sampleRate / 100 });
  const [dragVersion, setDragVersion] = useState(0);
  const [rubberBand, setRubberBand] = useState<RubberBand | null>(null);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [followPlayhead, setFollowPlayhead] = useState(true);
  const located = useMemo(() => locateClips(tracks), [tracks]);
  const projectEnd = Math.max(sampleRate, projectEndSample(tracks));

  const buildViewport = useCallback((): Viewport | null => {
    const canvas = glRef.current;
    if (!canvas || canvas.clientWidth <= 0 || canvas.clientHeight <= 0) return null;
    const dpr = window.devicePixelRatio || 1;
    return {
      startSample: view.startSample,
      endSample: view.startSample + view.samplesPerPixel * canvas.clientWidth,
      widthPx: canvas.clientWidth * dpr,
      heightPx: canvas.clientHeight * dpr,
      trackCount: tracks.length,
      laneHeightPx: LANE_HEIGHT_PX * dpr,
      sampleRate,
      tempoBpm,
      dpr,
    };
  }, [sampleRate, tempoBpm, tracks.length, view]);

  const interval = useMemo(
    () => snapIntervalSamples(snapMode, view.samplesPerPixel, sampleRate, tempoBpm),
    [snapMode, view.samplesPerPixel, sampleRate, tempoBpm],
  );
  const quantize = useCallback((sample: number) => snapSample(sample, interval), [interval]);

  useLayoutEffect(() => {
    if (!glRef.current || !overlayRef.current) return;
    try { rendererRef.current = new WebGL2Renderer(glRef.current, overlayRef.current); }
    catch (error) { console.error("WebGL2Renderer init failed:", error); }
    return () => { rendererRef.current?.destroy(); rendererRef.current = null; };
  }, []);

  useEffect(() => {
    peaksRef.current.clear();
    pendingPeaksRef.current.clear();
    rendererRef.current?.clearPeaks();
  }, [revision]);

  const loadVisiblePeaks = useCallback((vp: Viewport) => {
    for (let ti = 0; ti < tracks.length; ti++) {
      for (const clip of tracks[ti].clips) {
        if (clip.content.type !== "audio" || pendingPeaksRef.current.has(clip.clip_id)
          || !clipToPixels(clip, ti, vp)) continue;
        const fullWidthCss = clip.extent.len / view.samplesPerPixel;
        const plan = peakQueryPlan(clip.content.value.source_start, clip.content.value.source_len, fullWidthCss);
        if (!plan) continue;
        const { startFrame: sourceStart, endFrame: sourceEnd, bins } = plan;
        const cached = peaksRef.current.get(clip.clip_id);
        if (cached && cached.startFrame === sourceStart && cached.endFrame === sourceEnd
          && cached.bins >= bins) continue;
        pendingPeaksRef.current.add(clip.clip_id);
        void invoke<PeakQueryResponse>("query_peaks_with_coverage", {
          mediaId: clip.content.value.media_id, channel: 0,
          startFrame: sourceStart, endFrame: sourceEnd, bins,
        }).then((response) => {
          const data = Float32Array.from(response.data);
          if (data.length !== bins * 2) {
            console.warn("query_peaks returned an unexpected bin count", { requested: bins, returned: data.length / 2, sourceStart, sourceEnd });
            return;
          }
          if (response.clamped) console.warn("query_peaks range was clamped", {
            requested: [sourceStart, sourceEnd], covered: [response.start_frame, response.end_frame],
          });
          const peak: PeakData = { data, bins: data.length / 2,
            startFrame: response.start_frame, endFrame: response.end_frame };
          peaksRef.current.set(clip.clip_id, peak);
          rendererRef.current?.updatePeaks(clip.clip_id, peak);
        }).finally(() => pendingPeaksRef.current.delete(clip.clip_id));
      }
    }
  }, [tracks, view.samplesPerPixel]);

  const previewTracks = useMemo(() => {
    const drag = dragRef.current;
    if (!drag || drag.kind !== "move") return tracks;
    const moved = new Map<string, ClipDetail>();
    for (const item of drag.clips) {
      moved.set(item.clip.clip_id, {
        ...item.clip,
        placement: placementAt(quantize(item.clip.placement.start + drag.deltaSamples), item.clip),
      });
    }
    return tracks.map((track, targetIndex) => ({
      ...track,
      clips: [
        ...track.clips.filter((clip) => !moved.has(clip.clip_id)),
        ...drag.clips
          .filter((item) => item.trackIndex + drag.trackDelta === targetIndex)
          .map((item) => moved.get(item.clip.clip_id)!),
      ],
    }));
  }, [tracks, dragVersion, quantize]);

  useEffect(() => {
    let active = true;
    let raf = 0;
    const frame = () => {
      if (!active) return;
      raf = requestAnimationFrame(frame);
      const renderer = rendererRef.current;
      const vp = buildViewport();
      if (!renderer || !vp) return;
      if (glRef.current!.width !== vp.widthPx || glRef.current!.height !== vp.heightPx
        || overlayRef.current!.width !== vp.widthPx || overlayRef.current!.height !== vp.heightPx) {
        renderer.resize(vp.widthPx, vp.heightPx);
      }
      renderer.draw(vp, previewTracks, selectedClipIds, playheadSample, peaksRef.current);
      loadVisiblePeaks(vp);
    };
    raf = requestAnimationFrame(frame);
    return () => { active = false; cancelAnimationFrame(raf); };
  }, [buildViewport, loadVisiblePeaks, playheadSample, previewTracks, selectedClipIds]);

  useEffect(() => {
    if (!playing || !followPlayhead) return;
    const vp = buildViewport();
    if (!vp) return;
    const visible = vp.endSample - vp.startSample;
    if (playheadSample > vp.startSample + visible * 0.9 || playheadSample < vp.startSample) {
      setView((current) => ({ ...current, startSample: Math.max(0, playheadSample - visible * 0.15) }));
    }
  }, [buildViewport, followPlayhead, playheadSample, playing]);

  const zoom = useCallback((factor: number, anchorCssX?: number) => {
    const width = glRef.current?.clientWidth ?? 1;
    const anchor = anchorCssX ?? width / 2;
    setView((current) => {
      const spp = Math.max(MIN_SAMPLES_PER_PIXEL, Math.min(MAX_SAMPLES_PER_PIXEL, current.samplesPerPixel * factor));
      const anchorSample = current.startSample + anchor * current.samplesPerPixel;
      return { samplesPerPixel: spp, startSample: Math.max(0, anchorSample - anchor * spp) };
    });
  }, []);
  const fit = useCallback(() => {
    const width = glRef.current?.clientWidth ?? 1;
    setView({ startSample: 0, samplesPerPixel: Math.max(MIN_SAMPLES_PER_PIXEL, (projectEnd * 1.05) / width) });
  }, [projectEnd]);

  const onWheel = useCallback((event: React.WheelEvent) => {
    event.preventDefault();
    if (event.ctrlKey || event.metaKey) {
      const rect = containerRef.current!.getBoundingClientRect();
      zoom(event.deltaY > 0 ? 1.15 : 1 / 1.15, event.clientX - rect.left);
    } else {
      const delta = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.shiftKey ? event.deltaY : 0;
      if (delta) setView((current) => ({ ...current, startSample: Math.max(0, current.startSample + delta * current.samplesPerPixel) }));
    }
  }, [zoom]);

  const pointerPosition = (event: React.PointerEvent) => {
    const rect = containerRef.current!.getBoundingClientRect();
    return { x: event.clientX - rect.left, y: event.clientY - rect.top };
  };
  const seekAt = useCallback((cssX: number) => {
    const vp = buildViewport();
    if (!vp) return;
    const sample = Math.max(0, Math.round(xToSample(cssX * vp.dpr, vp)));
    void invoke("transport_control", { action: { action: "seek", sample } });
  }, [buildViewport]);
  const hitTest = useCallback((cssX: number, cssY: number) => {
    if (cssY < RULER_HEIGHT_PX) return null;
    const vp = buildViewport();
    if (!vp) return null;
    const x = cssX * vp.dpr;
    const y = (cssY - RULER_HEIGHT_PX) * vp.dpr;
    for (let ti = tracks.length - 1; ti >= 0; ti--) {
      for (const clip of tracks[ti].clips) {
        const px = clipToPixels(clip, ti, { ...vp, heightPx: vp.heightPx - RULER_HEIGHT_PX * vp.dpr });
        if (!px || x < px.x || x > px.x + px.w || y < px.y || y > px.y + px.h) continue;
        const edge = RESIZE_EDGE_PX * vp.dpr;
        const kind: DragKind = x - px.x < edge ? "trim-start" : px.x + px.w - x < edge ? "trim-end" : "move";
        return { ...located.get(clip.clip_id)!, kind };
      }
    }
    return null;
  }, [buildViewport, located, tracks]);

  const onPointerDown = useCallback((event: React.PointerEvent) => {
    setMenu(null);
    const { x, y } = pointerPosition(event);
    if (y < RULER_HEIGHT_PX) {
      seekingRef.current = true;
      event.currentTarget.setPointerCapture(event.pointerId);
      seekAt(x);
      return;
    }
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
    dragRef.current = { kind: hit.kind, primary: hit, clips, pointerStartX: event.clientX,
      pointerStartY: event.clientY, deltaSamples: 0, trackDelta: 0, duplicate: event.altKey };
    event.currentTarget.setPointerCapture(event.pointerId);
    setDragVersion((n) => n + 1);
  }, [hitTest, located, onSelectionChange, seekAt, selectedClipIds]);

  const onPointerMove = useCallback((event: React.PointerEvent) => {
    const { x, y } = pointerPosition(event);
    if (seekingRef.current) { seekAt(x); return; }
    if (rubberBand) { setRubberBand({ ...rubberBand, x, y }); return; }
    const drag = dragRef.current;
    if (!drag) return;
    drag.deltaSamples = Math.round((event.clientX - drag.pointerStartX) * view.samplesPerPixel);
    if (drag.kind === "move") {
      const rawDelta = Math.round((event.clientY - drag.pointerStartY) / LANE_HEIGHT_PX);
      const min = -Math.min(...drag.clips.map((item) => item.trackIndex));
      const max = tracks.length - 1 - Math.max(...drag.clips.map((item) => item.trackIndex));
      const candidate = Math.max(min, Math.min(max, rawDelta));
      const valid = drag.clips.every((item) => compatibleTrack(tracks[item.trackIndex + candidate], item.clip));
      if (valid) drag.trackDelta = candidate;
    }
    setDragVersion((n) => n + 1);
  }, [rubberBand, seekAt, tracks, view.samplesPerPixel]);

  const finishRubberBand = useCallback((band: RubberBand) => {
    const left = Math.min(band.startX, band.x), right = Math.max(band.startX, band.x);
    const top = Math.min(band.startY, band.y), bottom = Math.max(band.startY, band.y);
    const vp = buildViewport();
    if (!vp) return;
    const ids = new Set<string>();
    tracks.forEach((track, ti) => track.clips.forEach((clip) => {
      const px = clipToPixels(clip, ti, vp);
      if (!px) return;
      const x = px.x / vp.dpr, y = RULER_HEIGHT_PX + px.y / vp.dpr;
      if (x + px.w / vp.dpr >= left && x <= right && y + LANE_HEIGHT_PX >= top && y <= bottom) ids.add(clip.clip_id);
    }));
    onSelectionChange(ids, [...ids].at(-1) ?? null);
  }, [buildViewport, onSelectionChange, tracks]);

  const onPointerUp = useCallback(() => {
    if (seekingRef.current) { seekingRef.current = false; return; }
    if (rubberBand) { finishRubberBand(rubberBand); setRubberBand(null); return; }
    const drag = dragRef.current;
    dragRef.current = null;
    setDragVersion((n) => n + 1);
    if (!drag || (Math.abs(drag.deltaSamples) < 4 && drag.trackDelta === 0)) return;
    if (drag.kind === "move") {
      const commands: Batch["commands"] = drag.clips.map((item) => {
        const start = quantize(item.clip.placement.start + drag.deltaSamples);
        if (drag.duplicate) return { kind: "add_clip" as const, payload: {
          track: tracks[item.trackIndex + drag.trackDelta].track_id, clip: crypto.randomUUID(),
          placement: placementAt(start, item.clip), extent: structuredClone(item.clip.extent), content: structuredClone(item.clip.content),
        }};
        return { kind: "move_clip" as const, payload: { clip: item.clip.clip_id,
          to: placementAt(start, item.clip), track: tracks[item.trackIndex + drag.trackDelta].track_id } };
      });
      onApplyBatch({ label: drag.duplicate ? "Duplicate clips" : "Move clips", commands });
      return;
    }
    const clip = drag.primary.clip;
    const delta = drag.deltaSamples;
    const newLength = Math.max(1, drag.kind === "trim-start" ? clip.extent.len - delta : clip.extent.len + delta);
    onApplyBatch({ label: "Trim clip", commands: [{ kind: "trim_clip", payload: {
      clip: clip.clip_id, edge: drag.kind === "trim-start" ? "start" : "end",
      new_length: { type: clip.extent.type === "musical" ? "musical" : "samples", value: newLength },
    }}] });
  }, [finishRubberBand, onApplyBatch, quantize, rubberBand, tracks]);

  const selectedLocated = useCallback(() => [...selectedClipIds]
    .map((id) => located.get(id)).filter((item): item is LocatedClip => Boolean(item)), [located, selectedClipIds]);
  const copy = useCallback(() => { clipboardRef.current = selectedLocated().map((item) => structuredClone(item)); }, [selectedLocated]);
  const remove = useCallback(() => {
    const clips = selectedLocated();
    if (!clips.length) return;
    onApplyBatch({ label: "Delete clips", commands: clips.map((item) => ({ kind: "delete_clip", payload: { clip: item.clip.clip_id } })) });
    onSelectionChange(new Set(), null);
  }, [onApplyBatch, onSelectionChange, selectedLocated]);
  const paste = useCallback((at = playheadSample) => {
    const clips = clipboardRef.current;
    if (!clips.length) return;
    const starts = pasteStartSamples(clips.map((item) => item.clip.placement.start), at);
    const commands: Batch["commands"] = clips.map((item, index) => ({ kind: "add_clip", payload: {
      track: item.track.track_id, clip: crypto.randomUUID(),
      placement: placementAt(quantize(starts[index]), item.clip),
      extent: structuredClone(item.clip.extent), content: structuredClone(item.clip.content),
    }}));
    onApplyBatch({ label: "Paste clips", commands });
  }, [onApplyBatch, playheadSample, quantize]);
  const duplicate = useCallback(() => {
    const clips = selectedLocated();
    if (!clips.length) return;
    const groupStart = Math.min(...clips.map((item) => item.clip.placement.start));
    const groupEnd = Math.max(...clips.map((item) => item.clip.placement.start + item.clip.extent.len));
    clipboardRef.current = clips.map((item) => structuredClone(item));
    paste(groupEnd + (playheadSample - playheadSample) - groupStart + groupStart);
  }, [paste, playheadSample, selectedLocated]);
  const split = useCallback(() => {
    const item = lastSelectedClipId ? located.get(lastSelectedClipId) : undefined;
    if (!item) return;
    const at = quantize(playheadSample) - item.clip.placement.start;
    if (at <= 0 || at >= item.clip.extent.len) return;
    onApplyBatch({ label: "Split clip", commands: [{ kind: "split_clip", payload: {
      clip: item.clip.clip_id, right_clip: crypto.randomUUID(), at: { type: "samples", value: at },
    }}] });
  }, [lastSelectedClipId, located, onApplyBatch, playheadSample, quantize]);

  useEffect(() => {
    const keydown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.matches("input, textarea, select, [contenteditable='true']")) return;
      const command = event.metaKey || event.ctrlKey;
      if (command && (event.key === "=" || event.key === "+")) { event.preventDefault(); zoom(1 / 1.2); }
      else if (command && event.key === "-") { event.preventDefault(); zoom(1.2); }
      else if (event.shiftKey && event.key.toLowerCase() === "f") { event.preventDefault(); fit(); }
      else if (command && event.key.toLowerCase() === "c") { event.preventDefault(); copy(); }
      else if (command && event.key.toLowerCase() === "x") { event.preventDefault(); copy(); remove(); }
      else if (command && event.key.toLowerCase() === "v") { event.preventDefault(); paste(); }
      else if (command && event.key.toLowerCase() === "d") { event.preventDefault(); duplicate(); }
      else if (!command && event.key.toLowerCase() === "s") { event.preventDefault(); split(); }
      else if (event.key === "Delete" || event.key === "Backspace") { event.preventDefault(); remove(); }
    };
    window.addEventListener("keydown", keydown);
    return () => window.removeEventListener("keydown", keydown);
  }, [copy, duplicate, fit, paste, remove, split, zoom]);

  const totalHeight = Math.max(MIN_TIMELINE_CONTENT_HEIGHT_PX, RULER_HEIGHT_PX + tracks.length * LANE_HEIGHT_PX);
  const visibleSamples = view.samplesPerPixel * (glRef.current?.clientWidth ?? 1);
  const maxScroll = Math.max(0, projectEnd - visibleSamples);

  return <div className="timeline-editor">
    <div className="timeline-toolbar">
      <button onClick={() => zoom(1.2)} aria-label="Zoom out">−</button>
      <button onClick={() => zoom(1 / 1.2)} aria-label="Zoom in">＋</button>
      <button onClick={fit}>Fit</button>
      <label>Snap <select value={snapMode} onChange={(event) => onSnapModeChange(event.target.value as SnapMode)}>
        <option value="off">Off</option><option value="bar">Bar</option><option value="beat">Beat</option><option value="auto">Auto</option>
      </select></label>
      <button className={followPlayhead ? "active" : ""} onClick={() => setFollowPlayhead((value) => !value)}>Follow</button>
    </div>
    <div ref={containerRef} className="timeline-container" style={{ position: "relative", height: totalHeight, overflow: "hidden" }}
      onWheel={onWheel} onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={onPointerUp}
      onContextMenu={(event) => { event.preventDefault(); const p = pointerPosition(event as unknown as React.PointerEvent); const hit = hitTest(p.x, p.y);
        if (hit && !selectedClipIds.has(hit.clip.clip_id)) onSelectionChange(new Set([hit.clip.clip_id]), hit.clip.clip_id);
        setMenu({ x: p.x, y: p.y, clipId: hit?.clip.clip_id ?? null }); }}>
      <canvas ref={glRef} style={{ position: "absolute", inset: 0, width: "100%", height: "100%" }} />
      <div className="timeline-region-layer" aria-hidden="true">{previewTracks.flatMap((track, trackIndex) => track.clips.map((clip) => {
        const left = (clip.placement.start - view.startSample) / view.samplesPerPixel;
        const width = clip.extent.len / view.samplesPerPixel;
        if (left + width < 0) return null;
        return <div key={clip.clip_id} className={`timeline-region${selectedClipIds.has(clip.clip_id) ? " selected" : ""}${track.mute ? " muted" : ""}`}
          style={{ left, top: RULER_HEIGHT_PX + trackIndex * LANE_HEIGHT_PX + 5, width: Math.max(8, width), height: LANE_HEIGHT_PX - 10,
            borderColor: trackColor(trackIndex), backgroundColor: `${trackColor(trackIndex)}66` }}><strong>{track.name}</strong><span>{clip.content.type.toUpperCase()}</span></div>;
      }))}</div>
      <canvas ref={overlayRef} className="timeline-overlay" style={{ position: "absolute", zIndex: 2, inset: 0, width: "100%", height: "100%", pointerEvents: "none" }} />
      {rubberBand && <div className="timeline-rubber-band" style={{ left: Math.min(rubberBand.startX, rubberBand.x), top: Math.min(rubberBand.startY, rubberBand.y),
        width: Math.abs(rubberBand.x - rubberBand.startX), height: Math.abs(rubberBand.y - rubberBand.startY) }} />}
      {menu && <div className="timeline-context-menu" style={{ left: menu.x, top: menu.y }} onPointerDown={(event) => event.stopPropagation()}>
        <button onClick={() => { copy(); remove(); setMenu(null); }}>Cut</button><button onClick={() => { copy(); setMenu(null); }}>Copy</button>
        <button disabled={!clipboardRef.current.length} onClick={() => { paste(); setMenu(null); }}>Paste</button><button onClick={() => { duplicate(); setMenu(null); }}>Duplicate</button>
        <button disabled={!menu.clipId} onClick={() => { split(); setMenu(null); }}>Split at Playhead</button><button disabled={!menu.clipId} onClick={() => { remove(); setMenu(null); }}>Delete</button>
      </div>}
    </div>
    <input className="timeline-range" aria-label="Horizontal timeline scroll" type="range" min={0} max={Math.max(1, maxScroll)} step={Math.max(1, view.samplesPerPixel)}
      value={Math.min(view.startSample, Math.max(1, maxScroll))} onChange={(event) => setView((current) => ({ ...current, startSample: Number(event.target.value) }))} />
    <div className="sr-only" role="listbox" aria-label="Timeline clips">{tracks.flatMap((track) => track.clips.map((clip) =>
      <div role="option" aria-selected={selectedClipIds.has(clip.clip_id)} key={`accessible-${clip.clip_id}`}>{track.name}, starts at sample {clip.placement.start}</div>))}</div>
  </div>;
}
