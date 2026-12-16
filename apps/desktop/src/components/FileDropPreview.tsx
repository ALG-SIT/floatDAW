import { useEffect, useRef, useState, type RefObject } from "react";
import { draggedKinds, subscribeFileDrag } from "../fileDrop";
import { useI18n } from "../i18n";
import type { TrackDetail } from "../types";

interface FileDropProps {
  containerRef: RefObject<HTMLDivElement | null>;
  tracks: readonly TrackDetail[];
  trackLayouts: readonly { trackId: string; top: number; height: number }[];
  view: { startSample: number; samplesPerPixel: number };
  laneHeight: number;
  rulerHeight: number;
  playheadSample: number;
  quantize: (sample: number) => number;
  onDroppedFiles?: (paths: string[], trackId: string | null, sample: number) => void;
}
interface Drag { x: number; y: number; paths: string[] }

function landing({ x, y, paths }: Drag, { containerRef, tracks, trackLayouts, view, laneHeight, rulerHeight, quantize }: FileDropProps) {
  const container = containerRef.current;
  const rect = container?.getBoundingClientRect();
  if (!container || !rect?.width || !rect.height || !container.offsetWidth) return null;
  const hit = document.elementFromPoint(x, y);
  // The empty-project actions sit above the canvas and receive clicks, but
  // native file drags through those actions still belong to the arrangement.
  if (!container.contains(hit)) {
    const emptyPrompt = hit?.closest(".empty-timeline-prompt");
    if (!emptyPrompt || emptyPrompt.parentElement !== container.closest(".timeline-viewport")
      || !document.elementsFromPoint(x, y).some(element => container.contains(element))) return null;
  }
  // Like library drags, coordinates are already CSS client pixels. Account for
  // arrangement zoom once, independently of the backing canvas resolution.
  const scale = rect.width / container.offsetWidth;
  const localY = (y - rect.top) / scale;
  const layout = hit?.closest(".timeline-marker-lane, .timeline-sticky-ruler") ? undefined
    : trackLayouts.find(item => localY >= item.top && localY < item.top + item.height);
  const candidate = tracks.find(track => track.track_id === layout?.trackId);
  const matching = paths.find(path => {
    const kinds = draggedKinds([path]);
    return (candidate?.kind === "audio" && kinds.audio) || (candidate?.kind === "midi" && kinds.midi);
  });
  const track = matching ? candidate : undefined;
  const sample = quantize(view.startSample + (x - rect.left) / scale * view.samplesPerPixel);
  const bottom = Math.min(rect.bottom, container.closest(".timeline-viewport")?.getBoundingClientRect().bottom ?? rect.bottom);
  const last = trackLayouts.at(-1);
  const newTop = Math.max(rulerHeight, Math.min(last ? last.top + last.height : rulerHeight, (bottom - rect.top) / scale - laneHeight));
  return { sample, track, top: track && layout ? layout.top : newTop,
    left: (sample - view.startSample) / view.samplesPerPixel, width: container.offsetWidth,
    file: (matching ?? paths[0])?.split(/[\\/]/).pop() };
}

/** Native file drags have no browser DataTransfer. Use the same landing for the hint and import. */
export function FileDropPreview(props: FileDropProps) {
  const { t } = useI18n();
  const current = useRef(props);
  current.current = props;
  const [drag, setDrag] = useState<Drag | null>(null);
  useEffect(() => {
    let disposed = false;
    let paths: string[] = [];
    let unsubscribe: (() => void) | undefined;
    const refresh = () => setDrag(drag => drag && { ...drag });
    void subscribeFileDrag(event => {
      if (disposed) return;
      if (event.type === "leave" || event.type === "drop") {
        paths = [];
        setDrag(null);
        if (event.type === "drop" && event.paths.length) {
          const target = landing(event, current.current);
          const { onDroppedFiles, playheadSample, quantize } = current.current;
          onDroppedFiles?.(event.paths, target?.track?.track_id ?? null, target?.sample ?? quantize(playheadSample));
        }
        return;
      }
      if (event.type === "enter") paths = event.paths;
      if (paths.length) setDrag({ paths, x: event.x, y: event.y });
    }).then(fn => { if (disposed) fn(); else unsubscribe = fn; });
    document.addEventListener("scroll", refresh, true);
    window.addEventListener("resize", refresh);
    return () => {
      disposed = true;
      unsubscribe?.();
      document.removeEventListener("scroll", refresh, true);
      window.removeEventListener("resize", refresh);
    };
  }, []);
  if (!drag) return null;
  const drop = landing(drag, props);
  if (!drop) return null;
  const count = drag.paths.length;
  const hint = drop.track
    ? (count > 1 ? t("timeline.dropOnTrackAndNew", { count }) : t("timeline.dropOnTrack"))
    : (count > 1 ? t("timeline.dropNewTracks", { count }) : t("timeline.dropNewTrack"));
  const rightHalf = drop.left > drop.width / 2;
  return <div className="timeline-drop-target" style={{ top: drop.top, height: props.laneHeight, border: 0,
    boxShadow: "inset 0 0 0 2px var(--success)", pointerEvents: "none" }}>
    <span aria-hidden="true" style={{ position: "absolute", insetBlock: 0, left: drop.left, width: 2, background: "var(--success)" }} />
    <strong style={{ position: "absolute", ...(rightHalf ? { right: drop.width - drop.left + 6 } : { left: drop.left + 6 }),
      maxWidth: "calc(50% - 10px)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
      {drop.track && `${drop.track.name} · `}{drop.file}<br />{hint}
    </strong>
  </div>;
}
