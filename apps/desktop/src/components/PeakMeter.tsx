import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";

import { useTrackMeter } from "../meteringStore";

/** Seconds a clip indication stays lit before it decays on its own. */
const CLIP_HOLD_MS = 2500;
/** Per-update decay applied to the held peak marker (meters poll at ~10 Hz). */
const PEAK_HOLD_DECAY = 0.94;

interface Props {
  trackId?: string; level?: [number, number]; orientation?: "vertical" | "horizontal";
  /** Amplitude (linear) -> 0..1 position. Defaults to a -60..0 dBFS linear scale. */
  scale?: (amplitude: number) => number;
  /** Draw only the bars (no button, no focus stop), e.g. behind a slider that owns the pointer. */
  decorative?: boolean;
}

/**
 * Track/master level meter with a held peak marker and a self-clearing clip indication.
 *
 * The clip state used to latch forever and was drawn as a red outline around the whole
 * meter. Between level updates the bars sit near zero, so a track that once passed 0 dBFS
 * showed a permanent empty red-outlined box across its header — which reads as a broken
 * element rather than a clip warning. The indication is now a solid cap at the top of the
 * scale, it decays after `CLIP_HOLD_MS`, and a held peak marker keeps the meter legible
 * between updates.
 */
export default function PeakMeter({ trackId, level: propLevel, orientation = "vertical", scale, decorative = false }: Props) {
  const storeLevel = useTrackMeter(trackId ?? "");
  const level = trackId ? storeLevel : propLevel;
  const { t, th } = useI18n();
  const [clip, setClip] = useState(false);
  // Held peak per channel (L, R). The shared marker of the older meters uses the louder one.
  const [holds, setHolds] = useState<[number, number]>([0, 0]);
  const hold = Math.max(holds[0], holds[1]);
  const clipTimer = useRef<number | undefined>(undefined);
  const latestLevel = useRef(level);
  const lastLevel = useRef<[number, number] | null>(null);
  const levelIsFalling = useRef<[boolean, boolean]>([false, false]);
  const lastHolds = useRef<[number, number] | null>(null);
  const holdIsFalling = useRef<[boolean, boolean]>([false, false]);
  const lastHold = useRef<number | null>(null);
  const sharedHoldIsFalling = useRef(false);
  latestLevel.current = level;

  useEffect(() => {
    if (!level) return;
    const peak = Math.max(...level);
    setHolds(([l, r]) => [Math.max(level[0], l * PEAK_HOLD_DECAY), Math.max(level[1], r * PEAK_HOLD_DECAY)]);
    if (peak <= 1) return;
    setClip(true);
    window.clearTimeout(clipTimer.current);
    clipTimer.current = window.setTimeout(() => setClip(false), CLIP_HOLD_MS);
  }, [level]);

  useEffect(() => () => window.clearTimeout(clipTimer.current), []);

  // Silence snapshots reuse their tuple. Decay with elapsed time as well as
  // incoming samples so a held peak cannot freeze after transport stops.
  useEffect(() => {
    const timer = window.setInterval(() => {
      const [peakL, peakR] = latestLevel.current ?? [0, 0];
      const decay = (peak: number, current: number) => { const next = Math.max(peak, current * 0.75); return next < 0.001 ? 0 : next; };
      // Return the same tuple when nothing moved so a silent meter does not re-render every tick.
      setHolds(previous => {
        const next: [number, number] = [decay(peakL, previous[0]), decay(peakR, previous[1])];
        return next[0] === previous[0] && next[1] === previous[1] ? previous : next;
      });
    }, 100);
    return () => window.clearInterval(timer);
  }, []);

  useLayoutEffect(() => {
    if (!level) {
      lastLevel.current = null;
      levelIsFalling.current = [false, false];
    } else if (!lastLevel.current || level[0] !== lastLevel.current[0] || level[1] !== lastLevel.current[1]) {
      levelIsFalling.current = lastLevel.current
        ? [level[0] < lastLevel.current[0], level[1] < lastLevel.current[1]]
        : [false, false];
      lastLevel.current = [level[0], level[1]];
    }
    if (!lastHolds.current || lastHolds.current[0] !== holds[0] || lastHolds.current[1] !== holds[1]) {
      holdIsFalling.current = lastHolds.current ? [holds[0] < lastHolds.current[0], holds[1] < lastHolds.current[1]] : [false, false];
      lastHolds.current = [holds[0], holds[1]];
    }
    if (lastHold.current !== hold) {
      sharedHoldIsFalling.current = lastHold.current !== null && hold < lastHold.current;
      lastHold.current = hold;
    }
  }, [level, holds, hold]);

  if (!level) return null;

  const pct = (v: number) => `${Math.max(0, Math.min(100, (scale ? scale(v) : (20 * Math.log10(Math.max(v, .001)) + 60) / 60) * 100))}%`;
  const axis = orientation === "vertical" ? "height" : "width";
  const holdAxis = orientation === "vertical" ? "bottom" : "left";
  const levelChanged = lastLevel.current !== null
    && (level[0] !== lastLevel.current[0] || level[1] !== lastLevel.current[1]);
  const holdChanged = lastHold.current !== null && hold !== lastHold.current;
  const levelTransition = (index: 0 | 1) => {
    const falling = levelChanged ? level[index] < lastLevel.current![index] : levelIsFalling.current[index];
    return falling ? `${axis} 80ms linear` : "none";
  };
  const holdTransition = (holdChanged ? hold < lastHold.current! : sharedHoldIsFalling.current)
    ? `${holdAxis} 100ms linear`
    : "none";
  const channelHoldTransition = (index: 0 | 1) => {
    const changed = lastHolds.current !== null && holds[index] !== lastHolds.current[index];
    return (changed ? holds[index] < lastHolds.current![index] : holdIsFalling.current[index]) ? `${holdAxis} 100ms linear` : "none";
  };
  const reset = () => { setClip(false); setHolds([0, 0]); window.clearTimeout(clipTimer.current); };

  // The decorative (fader) meter draws one held-peak marker on each channel bar.
  const bars = <>
    <i style={{ [axis]: pct(level[0]), transition: levelTransition(0) }} /><i style={{ [axis]: pct(level[1]), transition: levelTransition(1) }} />
    {([0, 1] as const).map(index => holds[index] > 0.001 && <b key={index} className={`peak-meter-hold ${index === 0 ? "left" : "right"}`} style={{ [holdAxis]: pct(holds[index]), transition: channelHoldTransition(index) }} />)}
  </>;
  if (decorative) return <span className={`peak-meter ${orientation} decorative${clip ? " clipped" : ""}`} aria-hidden="true">{bars}</span>;

  return <button
    className={`peak-meter ${orientation}${clip ? " clipped" : ""}`}
    title={th("peakmeter.resetTitle") || undefined}
    aria-label={t("peakmeter.resetTitle")}
    onClick={(e) => { e.stopPropagation(); reset(); }}
  >
    <i style={{ [axis]: pct(level[0]), transition: levelTransition(0) }} /><i style={{ [axis]: pct(level[1]), transition: levelTransition(1) }} />
    <b className="peak-meter-hold" style={{ [holdAxis]: pct(hold), transition: holdTransition }} />
  </button>;
}
