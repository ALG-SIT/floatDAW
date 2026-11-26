import type { ReactNode } from "react";
import { keyAt, keyPrefersFlats, pitchClassName } from "../harmony";
import { useI18n } from "../i18n";
import { formatMusicalTick, sampleToBeatTick } from "../renderer";
import type { DesktopState, TransportView } from "../types";

interface Props {
  project: Pick<DesktopState, "sample_rate" | "tempo_bpm" | "tempo_changes" | "meter_segments" | "harmony">;
  transport?: TransportView;
  tempoInput: ReactNode;
  onRevealKeyLane: () => void;
}

export function TransportDisplay({ project, transport, tempoInput, onRevealKeyLane }: Props) {
  const { t } = useI18n();
  const sample = transport?.position_sample ?? 0;
  const tick = sampleToBeatTick(sample, { sampleRate: project.sample_rate, tempoBpm: project.tempo_bpm, tempoChanges: project.tempo_changes });
  const meter = project.meter_segments?.reduce<DesktopState["meter_segments"][number] | undefined>((active, entry) =>
    entry.start_beat <= tick && (!active || entry.start_beat >= active.start_beat) ? entry : active, undefined);
  const key = keyAt(project.harmony, tick);
  const tenths = Math.floor(sample * 10 / project.sample_rate);
  const seconds = String(Math.floor(tenths / 10) % 60).padStart(2, "0");
  return <div className="transport-display">
    <div className="transport-readout" title={t("transport.musicalPosition")}>
      <strong>{transport?.musical.bar ?? 1}.{transport?.musical.beat ?? 1}.{formatMusicalTick(transport?.musical.tick ?? 0)}</strong>
      <span>{t("propG.position")}</span>
    </div>
    <div className="transport-readout"><strong>{Math.floor(tenths / 600)}:{seconds}.{tenths % 10}</strong><span>{t("propG.time")}</span></div>
    <label className="transport-readout transport-bpm">{tempoInput}<span>{t("transport.tempo")}</span></label>
    {meter && <div className="transport-readout"><strong>{meter.time_signature.numerator}/{meter.time_signature.denominator}</strong><span>{t("propG.meter")}</span></div>}
    {key && <button type="button" className="transport-readout transport-key" title={t("chords.editKey")} onClick={onRevealKeyLane}>
      <strong>{pitchClassName(key.tonic, keyPrefersFlats(key))}</strong>
      <span>{t(`chords.mode.${key.mode}`)} · {t("chords.keyTitle")}</span>
    </button>}
  </div>;
}
