import { useEffect, useRef, useState } from "react";
import { subscribeLoopDrag } from "../loopDrag";
import { clipEndSample, clipStartSample, sampleToBeatTick, tickToBarPosition, type Viewport } from "../renderer";
import type { SongSection } from "../songMap";
import type { MeterSegment, TrackDetail } from "../types";
import { useI18n } from "../i18n";
import { LoopWaveformBars, useLoopWaveform } from "./LoopWaveform";
import "./loop-drop-preview.css";

interface LoopLanding { sample: number; top: number; track?: TrackDetail }
interface DraggedLoop { path: string; name: string }
type ResolveLanding = (x: number, y: number) => LoopLanding | null;
type Import = (paths: string[], trackId: string | null, sample: number) => void;

export function useLoopDrop(resolve: ResolveLanding, onImport?: Import) {
  const current = useRef({ resolve, onImport });
  current.current = { resolve, onImport };
  const [drag, setDrag] = useState<(DraggedLoop & { x: number; y: number }) | null>(null);
  const [, refreshGeometry] = useState(0);
  useEffect(() => {
    let loop: DraggedLoop | null = null;
    return subscribeLoopDrag(event => {
      if (event.type === "enter") loop = event.paths[0] ? { path: event.paths[0], name: event.name } : null;
      if (event.type === "leave" || event.type === "drop") {
        const dragged = loop;
        loop = null;
        setDrag(null);
        if (event.type === "drop" && dragged && event.paths[0] === dragged.path) {
          const landing = current.current.resolve(event.x, event.y);
          if (landing) current.current.onImport?.([dragged.path], landing.track?.track_id ?? null, landing.sample);
        }
      } else if (loop) {
        setDrag({ ...loop, x: event.x, y: event.y });
      }
    });
  }, []);
  const active = drag !== null;
  useEffect(() => {
    if (!active) return;
    const update = () => refreshGeometry(version => version + 1);
    document.addEventListener("scroll", update, true);
    window.addEventListener("resize", update);
    return () => {
      document.removeEventListener("scroll", update, true);
      window.removeEventListener("resize", update);
    };
  }, [active]);
  if (!drag || !onImport) return null;
  const landing = resolve(drag.x, drag.y);
  return landing ? { ...drag, ...landing } : null;
}

interface PreviewProps {
  drop: DraggedLoop & LoopLanding;
  view: { startSample: number; samplesPerPixel: number };
  timebase: Viewport;
  meterSegments?: MeterSegment[];
  laneHeight: number;
  width: number;
  sections?: SongSection[];
}

export function LoopDropPreview({ drop, view, timebase, meterSegments, laneHeight, width, sections }: PreviewProps) {
  const { t, language } = useI18n();
  const [element, setElement] = useState<HTMLDivElement | null>(null);
  const waveform = useLoopWaveform(drop.path, element);
  // The existing audio import preserves source time. Convert that span through the project
  // tempo/meter map for the readout rather than assuming 4/4 or a constant BPM.
  const duration = waveform?.duration_seconds;
  const durationSamples = duration && Number.isFinite(duration) && duration > 0 ? Math.round(duration * timebase.sampleRate) : 0;
  const end = drop.sample + durationSamples;
  const toX = (sample: number) => (sample - view.startSample) / view.samplesPerPixel;
  const barAt = (sample: number) => tickToBarPosition(sampleToBeatTick(sample, timebase), meterSegments);
  const startBar = barAt(drop.sample);
  const section = sections?.find(item => drop.sample >= item.start && drop.sample < item.end);
  const bars = new Intl.NumberFormat(language, { maximumFractionDigits: 2 }).format(barAt(end) - startBar);
  const label = [section?.name, t("loopE.position", { bar: Math.floor(startBar) }), durationSamples > 0 ? t("loopE.bars", { count: bars }) : null].filter(Boolean).join(" · ");
  const left = toX(drop.sample);
  return <div ref={setElement} className="loop-drop-overlay" aria-hidden="true">
    {!drop.track && <div className="loop-drop-new-lane" style={{ top: drop.top, height: laneHeight }}>
      <strong>{t("loopE.newTrack")}</strong>
    </div>}
    <div className="loop-drop-label" style={{ top: drop.top + 4, left: Math.min(Math.max(4, left), Math.max(4, width - 168)) }}>{label}</div>
    <div className={`loop-drop-region${durationSamples ? "" : " is-length-unknown"}`} data-anchor-sample={drop.sample}
      style={{ left, top: drop.top + 5, width: durationSamples ? durationSamples / view.samplesPerPixel : undefined, height: laneHeight - 10 }}>
      <div className="loop-drop-region-body">
        <strong title={drop.name}>{drop.name}</strong>
        {waveform && <LoopWaveformBars data={waveform} />}
        {durationSamples > 0 && drop.track?.clips.map(clip => {
          const overlapStart = Math.max(drop.sample, clipStartSample(clip, timebase));
          const overlapEnd = Math.min(end, clipEndSample(clip, timebase));
          if (overlapStart >= overlapEnd) return null;
          return <span key={clip.clip_id} className="loop-drop-overlap" style={{ left: toX(overlapStart) - left, width: toX(overlapEnd) - toX(overlapStart) }} />;
        })}
      </div>
    </div>
  </div>;
}
