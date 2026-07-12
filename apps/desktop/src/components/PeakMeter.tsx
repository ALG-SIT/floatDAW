import { useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";

interface Props { level?: [number, number]; orientation?: "vertical" | "horizontal"; }
export default function PeakMeter({ level, orientation = "vertical" }: Props) {
  const { t } = useI18n();
  const [clip, setClip] = useState(false); const hold = useRef(0);
  useEffect(() => { if (!level) return; const peak = Math.max(...level); hold.current = Math.max(peak, hold.current * .94); if (peak > 1) setClip(true); }, [level]);
  if (!level) return null;
  const pct = (v: number) => `${Math.max(0, Math.min(100, ((20 * Math.log10(Math.max(v, .001)) + 60) / 60) * 100))}%`;
  return <button className={`peak-meter ${orientation}${clip ? " clipped" : ""}`} title={t("peakmeter.resetTitle")} onClick={(e) => { e.stopPropagation(); setClip(false); hold.current = 0; }}>
    <i style={{ [orientation === "vertical" ? "height" : "width"]: pct(level[0]) }} /><i style={{ [orientation === "vertical" ? "height" : "width"]: pct(level[1]) }} />
  </button>;
}
