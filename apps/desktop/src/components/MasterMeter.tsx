import React from "react";
import { useI18n } from "../i18n";
import { MasterMeterView } from "../types";

import { useMeteringStore } from "../meteringStore";

export default function MasterMeter() {
  const data = useMeteringStore().master;
  const { t } = useI18n();

  const lufsM = data ? data.lufs_m : -70;
  const lufsS = data ? data.lufs_s : -70;
  const lufsI = data ? data.lufs_i : -70;
  const truePeak = data ? data.true_peak_db : -70;

  const formatDb = (val: number) => {
    if (val <= -70 || isNaN(val) || !isFinite(val)) return "-∞";
    return val.toFixed(1);
  };

  // Convert LUFS to percentage for visual bar (range: -60 to 0 LUFS)
  const lufsToPct = (val: number) => {
    const min = -60;
    const max = 0;
    const clamped = Math.max(min, Math.min(max, val));
    return ((clamped - min) / (max - min)) * 100;
  };

  // -14 LUFS line position
  const targetLufsLine = lufsToPct(-14);

  return (
    <div className="master-meter-container">
      <div className="master-meter-values">
        <div className="value-row" title={`${t("metering.lufs_m")} (LUFS)`}>
          <span>{t("metering.lufs_m_short")}</span>
          <strong className={lufsM > -14 ? "warning" : ""}>{formatDb(lufsM)}</strong>
        </div>
        <div className="value-row" title={`${t("metering.lufs_s")} (LUFS)`}>
          <span>{t("metering.lufs_s_short")}</span>
          <strong>{formatDb(lufsS)}</strong>
        </div>
        <div className="value-row" title={`${t("metering.lufs_i")} (LUFS)`}>
          <span>{t("metering.lufs_i_short")}</span>
          <strong className="integrated-value">{formatDb(lufsI)}</strong>
        </div>
        <div className="value-row" title={`${t("metering.true_peak")} (dBTP)`}>
          <span>{t("metering.true_peak_short")}</span>
          <strong className={truePeak > 0 ? "clip" : ""}>{formatDb(truePeak)}<small>dBTP</small></strong>
        </div>
      </div>

      <div className="master-meter-bars">
        <div className="lufs-bar-wrapper" title={`${t("metering.lufs_m")}: ${formatDb(lufsM)}`}>
          <span className="bar-label">M</span>
          <div className="lufs-bar-bg">
            <div className="lufs-bar-fill momentary" style={{ height: `${lufsToPct(lufsM)}%` }} />
            <div className="lufs-target-line" style={{ bottom: `${targetLufsLine}%` }} title={t("metering.target")} />
          </div>
        </div>

        <div className="lufs-bar-wrapper" title={`${t("metering.lufs_s")}: ${formatDb(lufsS)}`}>
          <span className="bar-label">S</span>
          <div className="lufs-bar-bg">
            <div className="lufs-bar-fill shortterm" style={{ height: `${lufsToPct(lufsS)}%` }} />
            <div className="lufs-target-line" style={{ bottom: `${targetLufsLine}%` }} />
          </div>
        </div>

        <div className="lufs-bar-wrapper" title={`${t("metering.lufs_i")}: ${formatDb(lufsI)}`}>
          <span className="bar-label">I</span>
          <div className="lufs-bar-bg">
            <div className="lufs-bar-fill integrated" style={{ height: `${lufsToPct(lufsI)}%` }} />
            <div className="lufs-target-line" style={{ bottom: `${targetLufsLine}%` }} />
          </div>
        </div>
      </div>
    </div>
  );
}
