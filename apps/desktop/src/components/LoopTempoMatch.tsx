import { useState } from "react";
import { useI18n } from "../i18n";
import "./loop-tempo-match.css";

const preference = "float.loopTempoMatch";

/** Duration multiplier (not playback speed); equal or unknown tempos need no stretch. */
export function loopStretchFactor(source: number | undefined, target: number | undefined): number | undefined {
  if (source === undefined || target === undefined || !Number.isFinite(source) || !Number.isFinite(target) || source <= 0 || target <= 0 || source === target) return;
  const factor = source / target;
  // Match the import limit: the 20–400 BPM UI range allows at most 20× expansion.
  return factor > 0 && factor <= 20 ? factor : undefined;
}

export function useLoopTempoMatch() {
  const [enabled, setEnabled] = useState(() => localStorage.getItem(preference) !== "off");
  const [bpm, setBpm] = useState<number>();
  return { enabled, bpm, setBpm, setEnabled(value: boolean) {
    setEnabled(value);
    localStorage.setItem(preference, value ? "on" : "off");
  } };
}

export function LoopTempoBadge({ from, to }: { from?: number; to?: number }) {
  const { t, language } = useI18n();
  if (from === undefined || to === undefined || !(from === to && Number.isFinite(from) && from > 0) && loopStretchFactor(from, to) === undefined) return null;
  return <span className={`loop-tempo-badge${from === to ? " is-original" : ""}`}>
    {from === to ? t("stretchV5.original") : `→${new Intl.NumberFormat(language, { maximumFractionDigits: 1 }).format(to)}`}
  </span>;
}

export function ClipStretchBadge({ factor }: { factor: number }) {
  const { t, language } = useI18n();
  return <span className="clip-stretch-badge" title={t("clip.stretchFactor")}>
    ×{new Intl.NumberFormat(language, { maximumFractionDigits: 2 }).format(factor)}
  </span>;
}

export function LoopTempoSetting({ enabled, setEnabled, bpm, targetBpm }: {
  enabled: boolean; setEnabled(value: boolean): void; bpm?: number; targetBpm: number;
}) {
  const { t, language } = useI18n();
  const factor = loopStretchFactor(bpm, targetBpm);
  const format = new Intl.NumberFormat(language, { maximumFractionDigits: 2 });
  return <div className="loop-tempo-setting">
    <strong>{t("stretchV5.placement")}</strong>
    <label>
      <input type="checkbox" role="switch" checked={enabled} onChange={event => setEnabled(event.currentTarget.checked)} />
      <span>{t("stretchV5.match")}</span>
      {enabled && factor !== undefined && bpm !== undefined && <small>{format.format(bpm)} → {format.format(targetBpm)} BPM (×{format.format(factor)})</small>}
    </label>
  </div>;
}
