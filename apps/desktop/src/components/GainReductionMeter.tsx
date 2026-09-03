import { useSyncExternalStore } from "react";
import { getMetering, subscribeMetering } from "../meteringStore";
import { useI18n } from "../i18n";

export default function GainReductionMeter({ instanceId }: { instanceId: string }) {
  const { t } = useI18n();
  const grValue = useSyncExternalStore(subscribeMetering, () => getMetering().gainReduction[instanceId] ?? 0, () => getMetering().gainReduction[instanceId] ?? 0);
  return (
    <div className="dynamics-gr-meter">
      <span className="gr-label">{t("metering.gr")}: {grValue.toFixed(1)} dB</span>
      <div className="gr-bar-container">
        <div className="gr-bar-fill" style={{ width: `${Math.max(0, Math.min(100, (Math.abs(grValue) / 24) * 100))}%` }} />
      </div>
    </div>
  );
}
