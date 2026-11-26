import { useEffect, useRef, useState } from "react";
import { loopStretchFactor } from "./LoopTempoMatch";
import { subscribeLoopDrag } from "../loopDrag";
import { clipEndSample, clipStartSample, sampleToBeatTick, tickToBarPosition, type Viewport } from "../renderer";
import type { SongSection } from "../songMap";
import type { MeterSegment, TrackDetail } from "../types";
import { useI18n } from "../i18n";
import { LoopWaveformBars, useLoopWaveform } from "./LoopWaveform";
import "./loop-drop-preview.css";

interface LoopLanding { sample: number; top: number; track?: TrackDetail; targetBpm: number }
interface DraggedLoop { path: string; name: string; bpm?: number }
type ResolveLanding = (x: number, y: number) => LoopLanding | null;
type Import = (paths: string[], trackId: string | null, sample: number, options: { stretchFactor?: number }) => void;

export function useLoopDrop(resolve: ResolveLanding, onImport?: Import) {
  const current = useRef({ resolve, onImport });
  current.current = { resolve, onImport };
  const [drag, setDrag] = useState<(DraggedLoop & { x: number; y: number }) | null>(null);
  const [, refreshGeometry] = useState(0);
  useEffect(() => {
    let loop: DraggedLoop | null = null;
    return subscribeLoopDrag(event => {
      if (event.type === "enter") loop = event.paths[0] ? { path: event.paths[0], name: event.name, bpm: event.bpm } : null;
      if (event.type === "leave" || event.type === "drop") {
        const dragged = loop;
        loop = null;
        setDrag(null);
        if (event.type === "drop" && dragged && event.paths[0] === dragged.path) {
          const landing = current.current.resolve(event.x, event.y);
          if (landing) current.current.onImport?.([dragged.path], landing.track?.track_id ?? null, landing.sample, { stretchFactor: loopStretchFactor(dragged.bpm, landing.targetBpm) });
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
  const factor = loopStretchFactor(drop.bpm, drop.targetBpm);
  const duration = waveform?.duration_seconds;
  const sourceRate = waveform?.sample_rate ?? timebase.sampleRate;
  // Import resampling floors its frame count. Recover the integer source frames first.
  const sourceSamples = duration && Number.isFinite(duration) && duration > 0 && sourceRate > 0
    ? Math.floor(Math.round(duration * sourceRate) * timebase.sampleRate / sourceRate) : 0;
  const durationSamples = sourceSamples ? Math.max(1, Math.round(sourceSamples * (factor ?? 1))) : 0;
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
    {factor !== undefined && sourceSamples > 0 && <div className="loop-drop-original"
      style={{ left, top: drop.top + 5, width: sourceSamples / view.samplesPerPixel, height: laneHeight - 10 }} />}
    <div className={`loop-drop-region${factor === undefined ? "" : " is-tempo-matched"}${durationSamples ? "" : " is-length-unknown"}`} data-anchor-sample={drop.sample}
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
