import React, { useLayoutEffect, useRef } from "react";
import { useI18n } from "../i18n";
import { formatLevelReadout, NO_READING } from "./dbMapping";
import { MasterMeterView } from "../types";

import { useMeteringStore } from "../meteringStore";

export default function MasterMeter() {
  const data = useMeteringStore().master;
  const { t } = useI18n();

  const lufsM = data ? data.lufs_m : -70;
  const lufsS = data ? data.lufs_s : -70;
  const lufsI = data ? data.lufs_i : -70;
  const truePeak = data ? data.true_peak_db : -70;

  const formatDb = (val: number) => formatLevelReadout(val);
  // Integrated / short-term loudness are unmeasured (not "−∞") until there is signal.
  const formatLoudness = (val: number) => formatLevelReadout(val, -70, NO_READING);

  // Convert LUFS to percentage for visual bar (range: -60 to 0 LUFS)
  const lufsToPct = (val: number) => {
    const min = -60;
    const max = 0;
    const clamped = Math.max(min, Math.min(max, val));
    return ((clamped - min) / (max - min)) * 100;
  };

  // -14 LUFS line position
  const targetLufsLine = lufsToPct(-14);
  const barHeights = {
    momentary: lufsToPct(lufsM),
    shortterm: lufsToPct(lufsS),
    integrated: lufsToPct(lufsI),
  };
  const lastBarHeights = useRef<typeof barHeights | null>(null);
  const barIsFalling = useRef({ momentary: false, shortterm: false, integrated: false });
  const priorBarHeights = lastBarHeights.current;
  const barHeightsChanged = priorBarHeights !== null &&
    (barHeights.momentary !== priorBarHeights.momentary
      || barHeights.shortterm !== priorBarHeights.shortterm
      || barHeights.integrated !== priorBarHeights.integrated);
  useLayoutEffect(() => {
    if (barHeightsChanged) {
      barIsFalling.current = {
        momentary: barHeights.momentary < priorBarHeights!.momentary,
        shortterm: barHeights.shortterm < priorBarHeights!.shortterm,
        integrated: barHeights.integrated < priorBarHeights!.integrated,
      };
    } else if (priorBarHeights === null) {
      barIsFalling.current = { momentary: false, shortterm: false, integrated: false };
    }
    lastBarHeights.current = barHeights;
  }, [barHeights.momentary, barHeights.shortterm, barHeights.integrated]);
  const downwardTransition = (key: keyof typeof barHeights, duration: number) =>
    (barHeightsChanged ? barHeights[key] < priorBarHeights![key] : barIsFalling.current[key])
      ? `height ${duration}ms linear`
      : "none";

  return (
    <div className="master-meter-container">
      <div className="master-meter-values">
        <div className="value-row" title={`${t("metering.lufs_m")} (LUFS)`}>
          <span>{t("metering.lufs_m_short")}</span>
          <strong className={lufsM > -14 ? "warning" : ""}>{formatDb(lufsM)}</strong>
        </div>
        <div className="value-row" title={`${t("metering.lufs_s")} (LUFS)`}>
          <span>{t("metering.lufs_s_short")}</span>
          <strong>{formatLoudness(lufsS)}</strong>
        </div>
        <div className="value-row" title={`${t("metering.lufs_i")} (LUFS)`}>
          <span>{t("metering.lufs_i_short")}</span>
          <strong className="integrated-value">{formatLoudness(lufsI)}</strong>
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
            <div className="lufs-bar-fill momentary" style={{ height: `${barHeights.momentary}%`, transition: downwardTransition("momentary", 100) }} />
            <div className="lufs-target-line" style={{ bottom: `${targetLufsLine}%` }} title={t("metering.target")} />
          </div>
        </div>

        <div className="lufs-bar-wrapper" title={`${t("metering.lufs_s")}: ${formatLoudness(lufsS)}`}>
          <span className="bar-label">S</span>
          <div className="lufs-bar-bg">
            <div className="lufs-bar-fill shortterm" style={{ height: `${barHeights.shortterm}%`, transition: downwardTransition("shortterm", 120) }} />
            <div className="lufs-target-line" style={{ bottom: `${targetLufsLine}%` }} />
          </div>
        </div>

        <div className="lufs-bar-wrapper" title={`${t("metering.lufs_i")}: ${formatLoudness(lufsI)}`}>
          <span className="bar-label">I</span>
          <div className="lufs-bar-bg">
            <div className="lufs-bar-fill integrated" style={{ height: `${barHeights.integrated}%`, transition: downwardTransition("integrated", 180) }} />
            <div className="lufs-target-line" style={{ bottom: `${targetLufsLine}%` }} />
          </div>
        </div>
      </div>
    </div>
  );
}
