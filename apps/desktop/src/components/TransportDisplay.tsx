import type { ReactNode } from "react";
import { keyAt, keyPrefersFlats, pitchClassName } from "../harmony";
import { useI18n } from "../i18n";
import { formatMusicalTick, sampleToBeatTick } from "../renderer";
import type { DesktopState, TransportView } from "../types";
import { TransportMeterControl, type MeterEditCommand } from "./TransportMeterControl";

interface Props {
  project: Pick<DesktopState, "sample_rate" | "tempo_bpm" | "tempo_changes" | "meter_segments" | "harmony" | "revision" | "project_path">;
  transport?: TransportView;
  tempoInput: ReactNode;
  onRevealKeyLane: () => void;
  meterDisabled: boolean;
  onMeterCommit: (command: MeterEditCommand, baseRevision: number) => void;
}

export function TransportDisplay({ project, transport, tempoInput, onRevealKeyLane, meterDisabled, onMeterCommit }: Props) {
  const { t } = useI18n();
  const sample = transport?.position_sample ?? 0;
  const tick = sampleToBeatTick(sample, { sampleRate: project.sample_rate, tempoBpm: project.tempo_bpm, tempoChanges: project.tempo_changes });
  const meter = project.meter_segments?.reduce<DesktopState["meter_segments"][number] | undefined>((active, entry) =>
    entry.start_beat <= tick && (!active || entry.start_beat >= active.start_beat) ? entry : active, undefined);
  const key = keyAt(project.harmony, tick);
  const tenths = Math.floor(sample * 10 / project.sample_rate);
  const seconds = String(Math.floor(tenths / 10) % 60).padStart(2, "0");
  const bar = String(transport?.musical.bar ?? 1);
  const keyMode = key?.mode === "major" ? "maj" : key?.mode === "natural_minor" ? "m" : key ? ` ${t(`chords.mode.${key.mode}`)}` : "";
  return <div className="transport-display">
    <div className="transport-readout" title={t("transport.musicalPosition")}>
      <strong><span className="transport-leading-zero">{"0".repeat(Math.max(0, 3 - bar.length))}</span>{bar}<span className="transport-beat">{transport?.musical.beat ?? 1}</span><small className="transport-tick">.{formatMusicalTick(transport?.musical.tick ?? 0)}</small></strong>
      <span>{t("tbar.barBeat")}</span>
    </div>
    <div className="transport-readout"><strong>{Math.floor(tenths / 600)}:{seconds}.{tenths % 10}</strong><span>{t("propG.time")}</span></div>
    <label className="transport-readout transport-bpm">{tempoInput}<span>{t("transport.tempo")}</span></label>
    {(meter || key) && <div className="transport-readout transport-meter">
      {meter && <TransportMeterControl key={project.project_path} segment={meter} revision={project.revision}
        disabled={meterDisabled} onCommit={onMeterCommit} />}
      {key ? <button type="button" className="transport-key" title={t("chords.editKey")}
        aria-label={`${pitchClassName(key.tonic, keyPrefersFlats(key))} ${t(`chords.mode.${key.mode}`)} · ${t("chords.editKey")}`}
        onClick={onRevealKeyLane}>{pitchClassName(key.tonic, keyPrefersFlats(key))}{keyMode}</button>
        : meter && <span>{t("propG.meter")}</span>}
    </div>}
  </div>;
}
