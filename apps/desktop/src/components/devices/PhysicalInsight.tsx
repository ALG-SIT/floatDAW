import { useEffect, useMemo, useState, type ReactNode } from "react";
import { useI18n } from "../../i18n";
import { noteName } from "./deviceMath";
import { estimateHarmonics, type HarmonicReading } from "./harmonicAnalysis";
import type { DeviceMeters } from "./useEditorMeters";
import "./physical-insight.css";

export function PhysicalInsight({ meters, noteRange, envelope }: {
  meters: DeviceMeters;
  noteRange?: readonly [number, number] | null;
  envelope?: ReactNode;
}) {
  const { t } = useI18n();
  const spectrum = meters.spectrum;
  const current = useMemo(() => meters.live && spectrum ? estimateHarmonics(spectrum.bin_hz, spectrum.output_db) : null, [meters.live, spectrum]);
  const [last, setLast] = useState<HarmonicReading | null>(null);
  useEffect(() => { if (current) setLast(current); }, [current]);
  const shape = current ?? last;
  const loudest = shape ? Math.max(...shape.levels.map(db => db ?? -120)) : -120;
  const bounds = noteRange ? `${noteName(noteRange[0])} – ${noteName(noteRange[1])}` : null;
  return <div className="physical-insight">
    {noteRange && <figure className="physical-insight-cell physical-insight-range">
      <figcaption>{t("loadV5.range")} <span>{bounds}</span></figcaption>
      <div className="physical-insight-keys" aria-hidden="true">
        {Array.from({ length: 128 }, (_, note) => <i key={note} data-outside={note < noteRange[0] || note > noteRange[1]} data-active={current?.note === note} />)}
      </div>
    </figure>}
    {envelope}
    <figure className="physical-insight-cell physical-insight-harmonics" data-live={current !== null}>
      <figcaption>{t("loadV5.harmonics")}<span>{current ? `${t("loadV5.estimated")} ${noteName(current.note)}` : "—"}</span></figcaption>
      <div className="physical-insight-partials" aria-label={t("loadV5.harmonics")}>
        {Array.from({ length: 8 }, (_, i) => {
          const db = shape?.levels[i];
          const height = db == null ? 0 : Math.max(0, (db - loudest + 55) / 55 * 100);
          return <div key={i} title={db != null && db > -120 ? `${i + 1}: ${db.toFixed(1)} dBFS` : undefined}>
            <div><i style={{ height: `${height}%` }} /></div><span>{i + 1}</span>
          </div>;
        })}
      </div>
    </figure>
  </div>;
}
