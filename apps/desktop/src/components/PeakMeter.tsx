import { useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";

import { useTrackMeter } from "../meteringStore";

/** Seconds a clip indication stays lit before it decays on its own. */
const CLIP_HOLD_MS = 2500;
/** Per-update decay applied to the held peak marker (meters poll at ~10 Hz). */
const PEAK_HOLD_DECAY = 0.94;

interface Props { trackId?: string; level?: [number, number]; orientation?: "vertical" | "horizontal"; }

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
export default function PeakMeter({ trackId, level: propLevel, orientation = "vertical" }: Props) {
  const storeLevel = useTrackMeter(trackId ?? "");
  const level = trackId ? storeLevel : propLevel;
  const { t } = useI18n();
  const [clip, setClip] = useState(false);
  const [hold, setHold] = useState(0);
  const clipTimer = useRef<number | undefined>(undefined);
  const latestLevel = useRef(level);
  latestLevel.current = level;

  useEffect(() => {
    if (!level) return;
    const peak = Math.max(...level);
    setHold((current) => Math.max(peak, current * PEAK_HOLD_DECAY));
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
      const peak = Math.max(...(latestLevel.current ?? [0, 0]));
      setHold(current => {
        const next = Math.max(peak, current * 0.75);
        return next < 0.001 ? 0 : next;
      });
    }, 100);
    return () => window.clearInterval(timer);
  }, []);

  if (!level) return null;

  const pct = (v: number) => `${Math.max(0, Math.min(100, ((20 * Math.log10(Math.max(v, .001)) + 60) / 60) * 100))}%`;
  const axis = orientation === "vertical" ? "height" : "width";
  const reset = () => { setClip(false); setHold(0); window.clearTimeout(clipTimer.current); };

  return <button
    className={`peak-meter ${orientation}${clip ? " clipped" : ""}`}
    title={t("peakmeter.resetTitle")}
    onClick={(e) => { e.stopPropagation(); reset(); }}
  >
    <i style={{ [axis]: pct(level[0]) }} /><i style={{ [axis]: pct(level[1]) }} />
    <b className="peak-meter-hold" style={{ [orientation === "vertical" ? "bottom" : "left"]: pct(hold) }} />
  </button>;
}
