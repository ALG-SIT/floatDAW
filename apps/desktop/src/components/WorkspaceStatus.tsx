import { useI18n } from "../i18n";
import type { BackendStatus } from "../types";

export function AudioStatusReadout({ backend, projectRate }: { backend?: BackendStatus; projectRate: number }) {
  const { t } = useI18n();
  const rate = backend?.actual_sample_rate;
  const buffer = backend?.actual_buffer_size;
  const duration = rate && rate > 0 && buffer && buffer > 0 ? (1000 * buffer / rate).toFixed(1) : null;
  return <div className="status-audio-readout">
    <span title={t("statusbar.sampleRate")}>{(rate ?? projectRate) / 1000} kHz</span>
    {buffer != null && buffer > 0 && <span title={t("settings.bufferSize")}>{t("propG.bufferFrames", { count: buffer })}</span>}
    {duration !== null && <span title={t("propG.bufferDuration")} aria-label={`${duration} ms: ${t("propG.bufferDuration")}`}>≈ {duration} ms</span>}
  </div>;
}
