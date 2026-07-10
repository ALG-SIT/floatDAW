import { invoke } from "@tauri-apps/api/core";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { Batch, ClipDetail, ClipPlacement, TrackDetail } from "./types";
import { WebGL2Renderer } from "./WebGL2Renderer";
import type { PeakData, Viewport } from "./renderer";
import { clipToPixels, xToSample } from "./renderer";
import { trackColor } from "./components/trackColors";

const LANE_HEIGHT_PX = 80;
const RULER_HEIGHT_PX = 24;
const MIN_TIMELINE_CONTENT_HEIGHT_PX = 360;
const RESIZE_EDGE_PX = 8;
const MIN_SAMPLES_PER_PIXEL = 1;
const MAX_SAMPLES_PER_PIXEL = 96000 * 60;

interface Props {
  tracks: TrackDetail[];
  sampleRate: number;
  revision: number;
  playheadSample: number;
  selectedClipId: string | null;
  snapMusical: boolean;
  onSelectClip: (id: string | null) => void;
  onApplyBatch: (batch: Batch) => void;
}

const DEFAULT_TEMPO_BPM = 120;

interface ViewState {
  startSample: number;
  samplesPerPixel: number;
}

type DragKind = "move" | "trim-start" | "trim-end";

interface DragState {
  kind: DragKind;
  trackIndex: number;
  clip: ClipDetail;
  pointerStartX: number;
  sampleAtPointerDown: number;
  originalPlacement: ClipPlacement;
  originalLen: number;
}

export default function Timeline({
  tracks,
  sampleRate,
  revision,
  playheadSample,
  selectedClipId,
  snapMusical,
  onSelectClip,
  onApplyBatch,
}: Props) {
  const glRef = useRef<HTMLCanvasElement>(null);
  const overlayRef = useRef<HTMLCanvasElement>(null);
  const rendererRef = useRef<WebGL2Renderer | null>(null);
  const rafRef = useRef<number | null>(null);
  const peaksRef = useRef<Map<string, PeakData>>(new Map());
  const pendingPeaksRef = useRef<Set<string>>(new Set());
  const dragRef = useRef<DragState | null>(null);

  const [view, setView] = useState<ViewState>({
    startSample: 0,
    samplesPerPixel: Math.round(sampleRate / 100), // ~1 px = 10ms at 48kHz
  });
  const [dragPreview, setDragPreview] = useState<number | null>(null); // delta in samples

  const quantizeSampleToBeat = useCallback(
    (sample: number): number => {
      if (!snapMusical) return sample;
      // Phase 0 keeps one constant tempo map (120 BPM); snap quantizes by beat in sample domain.
      const beatSamples = Math.max(
        1,
        Math.round((sampleRate * 60) / DEFAULT_TEMPO_BPM),
      );
      return Math.round(sample / beatSamples) * beatSamples;
    },
    [sampleRate, snapMusical],
  );

  const findSelectedClip = useCallback((): ClipDetail | null => {
    if (!selectedClipId) return null;
    for (const track of tracks) {
      const clip = track.clips.find((c) => c.clip_id === selectedClipId);
      if (clip) return clip;
    }
    return null;
  }, [selectedClipId, tracks]);

  // Initialize renderer
  useLayoutEffect(() => {
    const gl = glRef.current!;
    const ov = overlayRef.current!;
    try {
      rendererRef.current = new WebGL2Renderer(gl, ov);
    } catch (error) {
      console.error("WebGL2Renderer init failed:", error);
    }
    return () => {
      if (rafRef.current !== null) cancelAnimationFrame(rafRef.current);
      rendererRef.current?.destroy();
      rendererRef.current = null;
    };
  }, []);

  useEffect(() => {
    // Invalidate all peak cache entries on revision changes (undo/redo/import/edits).
    peaksRef.current.clear();
    pendingPeaksRef.current.clear();
    rendererRef.current?.clearPeaks();
  }, [revision]);

  // Build viewport from canvas dimensions + view state
  const buildViewport = useCallback((): Viewport | null => {
    const gl = glRef.current;
    if (!gl) return null;
    const dpr = window.devicePixelRatio || 1;
    const widthCssPx = gl.clientWidth;
    const widthPx = widthCssPx * dpr;
    const heightPx = gl.clientHeight * dpr;
    const endSample = view.startSample + view.samplesPerPixel * widthCssPx;
    return {
      startSample: view.startSample,
      endSample,
      widthPx,
      heightPx,
      trackCount: tracks.length,
      laneHeightPx: LANE_HEIGHT_PX * dpr,
      sampleRate,
    };
  }, [view, tracks.length, sampleRate]);

  // RAF draw loop
  useEffect(() => {
    let animating = true;
    const frame = () => {
      if (!animating) return;
      rafRef.current = requestAnimationFrame(frame);
      const renderer = rendererRef.current;
      const vp = buildViewport();
      if (!renderer || !vp) return;
      const dpr = window.devicePixelRatio || 1;
      if (
        glRef.current!.width !== vp.widthPx ||
        glRef.current!.height !== vp.heightPx
      ) {
        renderer.resize(vp.widthPx, vp.heightPx);
      }
      // Apply drag preview offset to selected clip
      let displayTracks = tracks;
      if (dragRef.current && dragPreview !== null) {
        const { clip, trackIndex } = dragRef.current;
        displayTracks = tracks.map((track, ti) => {
          if (ti !== trackIndex) return track;
          return {
            ...track,
            clips: track.clips.map((c) => {
              if (c.clip_id !== clip.clip_id) return c;
              return {
                ...c,
                placement: {
                  ...c.placement,
                  start: c.placement.start + dragPreview,
                },
              };
            }),
          };
        });
      }
      const phSample =
        dragRef.current?.kind === "move" && dragPreview !== null
          ? playheadSample
          : playheadSample;
      renderer.draw(vp, displayTracks, selectedClipId, phSample, peaksRef.current);
      loadVisiblePeaks(vp, tracks, dpr);
    };
    rafRef.current = requestAnimationFrame(frame);
    return () => {
      animating = false;
      if (rafRef.current !== null) cancelAnimationFrame(rafRef.current);
    };
  }, [tracks, selectedClipId, playheadSample, buildViewport, dragPreview]);

  // Lazy peak loader
  const loadVisiblePeaks = useCallback(
    (vp: Viewport, currentTracks: TrackDetail[], dpr: number) => {
      for (let ti = 0; ti < currentTracks.length; ti++) {
        const track = currentTracks[ti];
        for (const clip of track.clips) {
          if (clip.content.type !== "audio") continue;
          const mediaId = clip.content.value.media_id;
          const peakKey = clip.clip_id;
          const px = clipToPixels(clip, ti, vp);
          if (!px) continue;
          const clipStart = clip.placement.start;
          const clipLength = clip.extent.len;
          if (clipLength <= 0) continue;
          const sourceStart = clip.content.value.source_start;
          const sourceLength = clip.content.value.source_len;
          const visibleStart = Math.max(clipStart, vp.startSample);
          const visibleEnd = Math.min(clipStart + clipLength, vp.endSample);
          const framesPerProjectSample = sourceLength / clipLength;
          const visibleSourceStart = Math.max(
            sourceStart,
            Math.floor(
              sourceStart + (visibleStart - clipStart) * framesPerProjectSample,
            ),
          );
          const visibleSourceEnd = Math.min(
            sourceStart + sourceLength,
            Math.ceil(
              sourceStart + (visibleEnd - clipStart) * framesPerProjectSample,
            ),
          );
          const cached = peaksRef.current.get(peakKey);
          if (
            cached &&
            cached.startFrame <= visibleSourceStart &&
            cached.endFrame >= visibleSourceEnd
          ) continue;
          if (pendingPeaksRef.current.has(peakKey)) continue;

          // Fetch one viewport of overscan on either side. This preserves detail for
          // long files and avoids issuing a new IPC request on every small scroll.
          const visibleFrames = Math.max(1, visibleSourceEnd - visibleSourceStart);
          const queryStart = Math.max(
            sourceStart,
            Math.floor(visibleSourceStart - visibleFrames),
          );
          const queryEnd = Math.min(
            sourceStart + sourceLength,
            Math.ceil(visibleSourceEnd + visibleFrames),
          );
          const overscanRatio = (queryEnd - queryStart) / visibleFrames;
          const bins = Math.max(
            4,
            Math.min(8_192, Math.round((px.w / dpr / 2) * overscanRatio)),
          );
          pendingPeaksRef.current.add(peakKey);
          void invoke<ArrayBuffer>("query_peaks", {
            mediaId,
            channel: 0,
            startFrame: queryStart,
            endFrame: queryEnd,
            bins,
          }).then((buf) => {
            pendingPeaksRef.current.delete(peakKey);
            const data = new Float32Array(buf);
            const peakData: PeakData = {
              data,
              bins: data.length / 2,
              startFrame: queryStart,
              endFrame: queryEnd,
            };
            peaksRef.current.set(peakKey, peakData);
            rendererRef.current?.updatePeaks(peakKey, peakData);
          }).catch(() => {
            pendingPeaksRef.current.delete(peakKey);
          });
        }
      }
    },
    [],
  );

  // Wheel: zoom (ctrl/meta) or scroll
  const onWheel = useCallback(
    (event: React.WheelEvent<HTMLDivElement>) => {
      event.preventDefault();
      if (event.ctrlKey || event.metaKey) {
        // Zoom around pointer X
        const rect = (event.target as HTMLElement).getBoundingClientRect();
        const x = (event.clientX - rect.left) * (window.devicePixelRatio || 1);
        const vp = buildViewport();
        if (!vp) return;
        const anchorSample = vp.startSample + (x / vp.widthPx) * (vp.endSample - vp.startSample);
        const factor = event.deltaY > 0 ? 1.15 : 1 / 1.15;
        setView((v) => {
          const newSpp = Math.max(
            MIN_SAMPLES_PER_PIXEL,
            Math.min(MAX_SAMPLES_PER_PIXEL, v.samplesPerPixel * factor),
          );
          const newStart = anchorSample - (x / vp.widthPx) * newSpp * vp.widthPx;
          return { startSample: Math.max(0, newStart), samplesPerPixel: newSpp };
        });
      } else {
        // Horizontal scroll
        setView((v) => ({
          ...v,
          startSample: Math.max(0, v.startSample + event.deltaX * v.samplesPerPixel),
        }));
      }
    },
    [buildViewport],
  );

  // Hit-test for clip and drag kind at pointer coordinates
  const hitTest = useCallback(
    (clientX: number, clientY: number) => {
      const gl = glRef.current!;
      const rect = gl.getBoundingClientRect();
      const dpr = window.devicePixelRatio || 1;
      const x = (clientX - rect.left) * dpr;
      const y = (clientY - rect.top) * dpr;
      const contentY = RULER_HEIGHT_PX * dpr;
      if (y < contentY) return null;
      const vp = buildViewport();
      if (!vp) return null;
      for (let ti = 0; ti < tracks.length; ti++) {
        const track = tracks[ti];
        for (const clip of track.clips) {
          const px = clipToPixels(clip, ti, { ...vp, heightPx: vp.heightPx - contentY });
          if (!px) continue;
          const cy = contentY + px.y;
          if (x < px.x || x > px.x + px.w || y < cy || y > cy + px.h) continue;
          // Determine trim vs move
          let kind: DragKind = "move";
          if (x - px.x < RESIZE_EDGE_PX * dpr) kind = "trim-start";
          else if (px.x + px.w - x < RESIZE_EDGE_PX * dpr) kind = "trim-end";
          return { kind, ti, clip, track };
        }
      }
      return null;
    },
    [tracks, buildViewport],
  );

  const onPointerDown = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      const hit = hitTest(event.clientX, event.clientY);
      if (!hit) {
        onSelectClip(null);
        return;
      }
      onSelectClip(hit.clip.clip_id);
      (event.target as HTMLElement).setPointerCapture(event.pointerId);
      dragRef.current = {
        kind: hit.kind,
        trackIndex: hit.ti,
        clip: hit.clip,
        pointerStartX: event.clientX,
        sampleAtPointerDown: hit.clip.placement.start,
        originalPlacement: hit.clip.placement,
        originalLen: hit.clip.extent.len,
      };
      setDragPreview(0);
    },
    [hitTest, onSelectClip],
  );

  const onPointerMove = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      if (!drag) return;
      const dx = event.clientX - drag.pointerStartX;
      const dpr = window.devicePixelRatio || 1;
      const delta = dx * view.samplesPerPixel;
      if (drag.kind === "move") {
        setDragPreview(delta);
      } else {
        setDragPreview(delta);
      }
    },
    [view.samplesPerPixel],
  );

  const onPointerUp = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      dragRef.current = null;
      setDragPreview(null);
      if (!drag) return;
      const dx = event.clientX - drag.pointerStartX;
      const delta = Math.round(dx * view.samplesPerPixel);
      if (Math.abs(delta) < 4) return; // treat as click, no move

      const clip = drag.clip;
      const newStart = Math.max(0, drag.sampleAtPointerDown + delta);

      if (drag.kind === "move") {
        const newPlacement: ClipPlacement = snapMusical
          ? { type: "musical", start: newStart }
          : { type: "absolute", start: newStart };
        onApplyBatch({
          label: "Move clip",
          commands: [
            {
              kind: "move_clip",
              payload: { clip: clip.clip_id, to: newPlacement, track: null },
            },
          ],
        });
      } else if (drag.kind === "trim-start") {
        const newLen = Math.max(1, drag.originalLen - delta);
        onApplyBatch({
          label: "Trim clip start",
          commands: [
            {
              kind: "trim_clip",
              payload: {
                clip: clip.clip_id,
                edge: "start",
                new_length: { type: "samples", value: newLen },
              },
            },
          ],
        });
      } else {
        const newLen = Math.max(1, drag.originalLen + delta);
        onApplyBatch({
          label: "Trim clip end",
          commands: [
            {
              kind: "trim_clip",
              payload: {
                clip: clip.clip_id,
                edge: "end",
                new_length: { type: "samples", value: newLen },
              },
            },
          ],
        });
      }
    },
    [view.samplesPerPixel, snapMusical, onApplyBatch],
  );

  // Delete selected clip via destructive confirm
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        event.target instanceof HTMLElement
        && (event.target.tagName === "INPUT"
          || event.target.tagName === "TEXTAREA"
          || event.target.isContentEditable)
      ) {
        return;
      }

      if (event.key.toLowerCase() === "s" && !event.metaKey && !event.ctrlKey) {
        const clip = findSelectedClip();
        if (!clip) return;
        const splitSample = quantizeSampleToBeat(playheadSample);
        const clipStart = clip.placement.start;
        const clipLen = clip.extent.len;
        const relative = splitSample - clipStart;
        const canSplit = relative > 0 && relative < clipLen;
        if (!canSplit) {
          return;
        }
        event.preventDefault();
        onApplyBatch({
          label: "Split clip",
          commands: [
            {
              kind: "split_clip",
              payload: {
                clip: clip.clip_id,
                right_clip: crypto.randomUUID(),
                at: { type: "samples", value: relative },
              },
            },
          ],
        });
        return;
      }

      if (event.key !== "Delete" && event.key !== "Backspace") return;
      if (!selectedClipId) return;
      for (const track of tracks) {
        const clip = track.clips.find((c) => c.clip_id === selectedClipId);
        if (!clip) continue;
        onApplyBatch({
          label: `Delete clip`,
          commands: [{ kind: "delete_clip", payload: { clip: clip.clip_id } }],
        });
        onSelectClip(null);
        return;
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    selectedClipId,
    tracks,
    playheadSample,
    onApplyBatch,
    onSelectClip,
    findSelectedClip,
    quantizeSampleToBeat,
  ]);

  const totalHeight = Math.max(
    MIN_TIMELINE_CONTENT_HEIGHT_PX,
    RULER_HEIGHT_PX + tracks.length * LANE_HEIGHT_PX,
  );

  return (
    <div
      className="timeline-container"
      style={{ position: "relative", height: totalHeight, overflow: "hidden" }}
      onWheel={onWheel}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
    >
      <canvas
        ref={glRef}
        style={{ position: "absolute", inset: 0, width: "100%", height: "100%" }}
      />
      <div className="timeline-region-layer" aria-hidden="true">
        {tracks.flatMap((track, trackIndex) =>
          track.clips.map((clip) => {
            const left = (clip.placement.start - view.startSample) / view.samplesPerPixel;
            const width = clip.extent.len / view.samplesPerPixel;
            if (left + width < 0) return null;
            return (
              <div
                className={`timeline-region${clip.clip_id === selectedClipId ? " selected" : ""}${track.mute ? " muted" : ""}`}
                key={clip.clip_id}
                style={{
                  left,
                  top: RULER_HEIGHT_PX + trackIndex * LANE_HEIGHT_PX + 5,
                  width: Math.max(8, width),
                  height: LANE_HEIGHT_PX - 10,
                  borderColor: trackColor(trackIndex),
                  backgroundColor: `${trackColor(trackIndex)}66`,
                }}
              >
                <strong>{track.name}</strong>
                <span>{clip.content.type === "audio" ? "AUDIO" : "MIDI"}</span>
              </div>
            );
          }),
        )}
      </div>
      <canvas
        ref={overlayRef}
        style={{
          position: "absolute",
          inset: 0,
          width: "100%",
          height: "100%",
          pointerEvents: "none",
        }}
      />
      <div className="sr-only" role="listbox" aria-label="Timeline clips">
        {tracks.flatMap((track) =>
          track.clips.map((clip) => (
            <div
              role="option"
              aria-selected={clip.clip_id === selectedClipId}
              key={`accessible-${clip.clip_id}`}
            >
              {track.name}, starts at sample {clip.placement.start}, length {clip.extent.len} samples
            </div>
          )),
        )}
      </div>
    </div>
  );
}
