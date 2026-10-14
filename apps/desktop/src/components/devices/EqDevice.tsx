import { useMemo, useRef, useState } from "react";
import { useI18n } from "../../i18n";
import { DeviceKnob, DeviceScreen, LevelMeter, useKeyGesture, useSvgDrag } from "./DeviceControls";
import type { DeviceController, ParamValues } from "./useDeviceController";
import type { DeviceMeters } from "./useEditorMeters";
import {
  ANALYZER_MAX_HZ,
  ANALYZER_MIN_HZ,
  EQ_GAIN_RANGE_DB,
  EQ_LOW_SHELF_HZ,
  EQ_MID_FREQUENCY_MAX_HZ,
  EQ_MID_FREQUENCY_MIN_HZ,
  clamp,
  eqBandCentres,
  eqResponseDb,
  formatDb,
  formatHz,
  logPosition,
  logValue,
  spectrumColumns,
} from "./deviceMath";

export const EQ_PARAMS = ["low_gain_db", "mid_gain_db", "mid_frequency_hz", "high_gain_db"] as const;

const W = 640;
const H = 280;
const PLOT = { left: 34, right: W - 10, top: 12, bottom: H - 24 };
const PLOT_W = PLOT.right - PLOT.left;
const PLOT_H = PLOT.bottom - PLOT.top;
const ANALYZER_TOP_DB = -6;
const ANALYZER_FLOOR_DB = -90;
const COLUMNS = 160;
const BAND_TONES = { low: "#5fb3cf", mid: "#e3b25a", high: "#c792d8" } as const;
type Band = keyof typeof BAND_TONES;
/** Handle glyphs stay Latin in every language: they label positions, not words. */
const BAND_LETTERS: Record<Band, string> = { low: "L", mid: "M", high: "H" };
const GAIN_PARAM: Record<Band, string> = { low: "low_gain_db", mid: "mid_gain_db", high: "high_gain_db" };

const xOf = (hz: number) => PLOT.left + logPosition(hz, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ) * PLOT_W;
const hzOf = (x: number) => logValue((x - PLOT.left) / PLOT_W, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ);
const yOfGain = (db: number) => PLOT.top + (1 - (clamp(db, -EQ_GAIN_RANGE_DB - 2, EQ_GAIN_RANGE_DB + 2) + EQ_GAIN_RANGE_DB) / (2 * EQ_GAIN_RANGE_DB)) * PLOT_H;
const yOfAnalyzer = (db: number) =>
  PLOT.top + (1 - (clamp(db, ANALYZER_FLOOR_DB, ANALYZER_TOP_DB) - ANALYZER_FLOOR_DB) / (ANALYZER_TOP_DB - ANALYZER_FLOOR_DB)) * PLOT_H;

const GRID_HZ = [50, 100, 200, 500, 1000, 2000, 5000, 10000];
const GRID_DB = [-12, -6, 0, 6, 12];

/** Keeps analyzer columns steady: rises immediately, falls gently between polls. */
function useSmoothedColumns(magnitudes: readonly number[] | undefined, binHz: number | undefined, live: boolean) {
  const previous = useRef<number[] | null>(null);
  return useMemo(() => {
    if (!magnitudes || !binHz || !live) {
      previous.current = null;
      return null;
    }
    const next = spectrumColumns(magnitudes, binHz, COLUMNS);
    const prior = previous.current;
    const smoothed = prior ? next.map((value, index) => Math.max(value, (prior[index] ?? value) - 3)) : next;
    previous.current = smoothed;
    return smoothed;
  }, [magnitudes, binHz, live]);
}

function analyzerPath(columns: readonly number[], close: boolean): string {
  let d = "";
  columns.forEach((db, index) => {
    const x = PLOT.left + ((index + 0.5) / columns.length) * PLOT_W;
    d += `${index === 0 ? "M" : "L"}${x.toFixed(1)} ${yOfAnalyzer(db).toFixed(1)}`;
  });
  return close ? `${d}L${PLOT.right} ${PLOT.bottom}L${PLOT.left} ${PLOT.bottom}Z` : d;
}

export function EqDevice({ ctl, meters, sampleRate }: { ctl: DeviceController; meters: DeviceMeters; sampleRate: number }) {
  const { t } = useI18n();
  const settings = {
    lowGainDb: ctl.value("low_gain_db"),
    midGainDb: ctl.value("mid_gain_db"),
    midFrequencyHz: ctl.value("mid_frequency_hz", 1000),
    highGainDb: ctl.value("high_gain_db"),
  };
  const [hover, setHover] = useState<number | null>(null);
  const centres = eqBandCentres(settings.midFrequencyHz, sampleRate);
  const highBoundaryHz = centres.high;
  const splitX = xOf(settings.midFrequencyHz);
  const bandLabels: Record<Band, string> = { low: t("device.low"), mid: t("device.mid"), high: t("device.high") };

  let curve = "";
  for (let i = 0; i <= 220; i += 1) {
    const hz = logValue(i / 220, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ);
    curve += `${i === 0 ? "M" : "L"}${xOf(hz).toFixed(1)} ${yOfGain(eqResponseDb(hz, settings, sampleRate)).toFixed(1)}`;
  }

  const pre = useSmoothedColumns(meters.spectrum?.input_db, meters.spectrum?.bin_hz, meters.live);
  const post = useSmoothedColumns(meters.spectrum?.output_db, meters.spectrum?.bin_hz, meters.live);

  const bandAt = (x: number): Band => (x < xOf(EQ_LOW_SHELF_HZ) ? "low" : x < xOf(highBoundaryHz) ? "mid" : "high");

  const drag = useSvgDrag<{ kind: "split"; start: number } | { kind: "band"; band: Band; start: number }>(ctl, {
    start: (point, target) => {
      if (point.y < PLOT.top - 4 || point.y > PLOT.bottom + 4) return null;
      const node = target instanceof Element ? target.closest<SVGGElement>(".eq-node[data-band]") : null;
      if (node) {
        const band = node.dataset.band as Band | undefined;
        if (band && band in GAIN_PARAM) return { kind: "band", band, start: ctl.value(GAIN_PARAM[band]) };
      }
      if (Math.abs(point.x - splitX) < 9) return { kind: "split", start: settings.midFrequencyHz };
      const band = bandAt(point.x);
      return { kind: "band", band, start: ctl.value(GAIN_PARAM[band]) };
    },
    move: (context, { dx, dy }): ParamValues => {
      if (context.kind === "split") {
        const hz = clamp(logValue(logPosition(context.start, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ) + dx / PLOT_W, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ), EQ_MID_FREQUENCY_MIN_HZ, EQ_MID_FREQUENCY_MAX_HZ);
        return { mid_frequency_hz: Math.round(hz) };
      }
      const db = clamp(context.start - (dy / PLOT_H) * 2 * EQ_GAIN_RANGE_DB, -EQ_GAIN_RANGE_DB, EQ_GAIN_RANGE_DB);
      return { [GAIN_PARAM[context.band]]: Math.round(db * 10) / 10 };
    },
  });

  const stepBand = (band: Band) => (direction: "up" | "down" | "left" | "right", fine: boolean, coarse: boolean) => {
    if (direction === "up" || direction === "down") {
      const stepDb = fine ? 0.1 : coarse ? 3 : 0.5;
      const next = clamp(ctl.value(GAIN_PARAM[band]) + (direction === "up" ? stepDb : -stepDb), -EQ_GAIN_RANGE_DB, EQ_GAIN_RANGE_DB);
      return { [GAIN_PARAM[band]]: Math.round(next * 10) / 10 };
    }
    if (band === "low") return null;
    const factor = fine ? 1.01 : coarse ? 1.25 : 1.05;
    const hz = settings.midFrequencyHz * (direction === "right" ? factor : 1 / factor);
    return { mid_frequency_hz: Math.round(clamp(hz, EQ_MID_FREQUENCY_MIN_HZ, EQ_MID_FREQUENCY_MAX_HZ)) };
  };
  const lowKeys = useKeyGesture(ctl, stepBand("low"));
  const midKeys = useKeyGesture(ctl, stepBand("mid"));
  const highKeys = useKeyGesture(ctl, stepBand("high"));
  const keys = { low: lowKeys, mid: midKeys, high: highKeys };

  const hoverHz = hover === null ? null : hzOf(hover);

  return (
    <div className="device-layout device-eq">
      <DeviceScreen
        label={t("device.eq.display")}
        hint={t("device.eq.hint")}
        idleText={t("device.idle")}
        live={meters.live}
        footer={
          <span className="device-legend">
            <i className="pre" />
            {t("device.eq.pre")}
            <i className="post" />
            {t("device.eq.post")}
          </span>
        }
      >
        <svg
          viewBox={`0 0 ${W} ${H}`}
          className="device-svg eq-svg"
          data-testid="eq-display"
          {...drag}
          onMouseMove={(event) => {
            const rect = event.currentTarget.getBoundingClientRect();
            if (rect.width > 0) setHover(((event.clientX - rect.left) / rect.width) * W);
          }}
          onMouseLeave={() => setHover(null)}
          onDoubleClick={(event) => {
            const rect = event.currentTarget.getBoundingClientRect();
            if (rect.width === 0) return;
            const x = ((event.clientX - rect.left) / rect.width) * W;
            const node = event.target instanceof Element ? event.target.closest<SVGGElement>(".eq-node[data-band]") : null;
            const nodeBand = node?.dataset.band as Band | undefined;
            if (nodeBand && nodeBand in GAIN_PARAM) void ctl.commit({ [GAIN_PARAM[nodeBand]]: 0 });
            else if (Math.abs(x - splitX) < 9) void ctl.commit({ mid_frequency_hz: ctl.spec("mid_frequency_hz")?.default_value ?? 1000 });
            else void ctl.commit({ [GAIN_PARAM[bandAt(x)]]: 0 });
          }}
        >
          <rect x={PLOT.left} y={PLOT.top} width={PLOT_W} height={PLOT_H} className="device-plot-bg" />
          {/* Band regions */}
          <rect x={PLOT.left} y={PLOT.top} width={xOf(EQ_LOW_SHELF_HZ) - PLOT.left} height={PLOT_H} fill={BAND_TONES.low} className="eq-band-region" />
          <rect x={xOf(EQ_LOW_SHELF_HZ)} y={PLOT.top} width={xOf(highBoundaryHz) - xOf(EQ_LOW_SHELF_HZ)} height={PLOT_H} fill={BAND_TONES.mid} className="eq-band-region" />
          <rect x={xOf(highBoundaryHz)} y={PLOT.top} width={PLOT.right - xOf(highBoundaryHz)} height={PLOT_H} fill={BAND_TONES.high} className="eq-band-region" />
          {GRID_HZ.map((hz) => (
            <g key={hz}>
              <line x1={xOf(hz)} x2={xOf(hz)} y1={PLOT.top} y2={PLOT.bottom} className="device-grid" />
              <text x={xOf(hz)} y={H - 8} className="device-axis-text" textAnchor="middle">
                {hz >= 1000 ? `${hz / 1000}k` : hz}
              </text>
            </g>
          ))}
          {GRID_DB.map((db) => (
            <g key={db}>
              <line x1={PLOT.left} x2={PLOT.right} y1={yOfGain(db)} y2={yOfGain(db)} className={db === 0 ? "device-grid strong" : "device-grid"} />
              <text x={PLOT.left - 6} y={yOfGain(db) + 3} className="device-axis-text" textAnchor="end">
                {db > 0 ? `+${db}` : db}
              </text>
            </g>
          ))}
          {[-30, -60].map((db) => (
            <text key={db} x={PLOT.right - 4} y={yOfAnalyzer(db) - 3} className="device-axis-text analyzer-axis" textAnchor="end">
              {db} dBFS
            </text>
          ))}
          {pre && <path d={analyzerPath(pre, true)} className="eq-analyzer pre" data-testid="eq-analyzer-pre" />}
          {post && <path d={analyzerPath(post, false)} className="eq-analyzer post" data-testid="eq-analyzer-post" />}
          <line x1={xOf(EQ_LOW_SHELF_HZ)} x2={xOf(EQ_LOW_SHELF_HZ)} y1={PLOT.top} y2={PLOT.bottom} className="eq-split fixed" />
          <line x1={xOf(highBoundaryHz)} x2={xOf(highBoundaryHz)} y1={PLOT.top} y2={PLOT.bottom} className="eq-split fixed" />
          <path d={`${curve}L${PLOT.right} ${yOfGain(0)}L${PLOT.left} ${yOfGain(0)}Z`} className="eq-curve-fill" />
          <path d={curve} className="eq-curve" data-testid="eq-curve" />
          {/* Mid peak center: drag sideways */}
          <g
            className="eq-split-handle"
            role="slider"
            tabIndex={0}
            aria-label={t("device.mid")}
            aria-valuemin={EQ_MID_FREQUENCY_MIN_HZ}
            aria-valuemax={EQ_MID_FREQUENCY_MAX_HZ}
            aria-valuenow={Math.round(settings.midFrequencyHz)}
            aria-valuetext={formatHz(settings.midFrequencyHz)}
            {...keys.mid}
            onKeyDown={(event) => {
              if (event.key === "ArrowUp" || event.key === "ArrowDown") return;
              keys.mid.onKeyDown(event);
            }}
          >
            <line x1={splitX} x2={splitX} y1={PLOT.top} y2={PLOT.bottom} className="eq-split" />
            <rect x={splitX - 30} y={PLOT.top} width={60} height={16} rx={8} className="eq-split-tab" />
            <text x={splitX} y={PLOT.top + 11.5} textAnchor="middle" className="eq-split-text">
              {formatHz(settings.midFrequencyHz)}
            </text>
          </g>
          {(["low", "mid", "high"] as const).map((band) => {
            const db = ctl.value(GAIN_PARAM[band]);
            return (
              <g
                key={band}
                className="eq-node"
                role="slider"
                tabIndex={0}
                aria-label={bandLabels[band]}
                aria-valuemin={-EQ_GAIN_RANGE_DB}
                aria-valuemax={EQ_GAIN_RANGE_DB}
                aria-valuenow={Math.round(db * 10) / 10}
                aria-valuetext={formatDb(db)}
                data-band={band}
                {...keys[band]}
              >
                <line x1={xOf(centres[band])} x2={xOf(centres[band])} y1={yOfGain(0)} y2={yOfGain(db)} stroke={BAND_TONES[band]} className="eq-node-stem" />
                <circle cx={xOf(centres[band])} cy={yOfGain(db)} r={11} fill={BAND_TONES[band]} className="eq-node-dot" />
                <text x={xOf(centres[band])} y={yOfGain(db) + 4} textAnchor="middle" className="eq-node-text">
                  {BAND_LETTERS[band]}
                </text>
              </g>
            );
          })}
          {hoverHz !== null && hover !== null && hover >= PLOT.left && hover <= PLOT.right && (
            <g className="device-readout" pointerEvents="none">
              <line x1={hover} x2={hover} y1={PLOT.top} y2={PLOT.bottom} className="device-crosshair" />
              <text x={Math.min(hover + 6, PLOT.right - 90)} y={PLOT.bottom - 6} className="device-readout-text">
                {formatHz(hoverHz)} · {formatDb(eqResponseDb(hoverHz, settings, sampleRate))}
              </text>
            </g>
          )}
        </svg>
      </DeviceScreen>
      <div className="device-controls-row">
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="low_gain_db" label={bandLabels.low} format={(v) => formatDb(v)} size="large" centerSnap tone={BAND_TONES.low} step={0.1} />
          <DeviceKnob ctl={ctl} id="mid_gain_db" label={bandLabels.mid} format={(v) => formatDb(v)} size="large" centerSnap tone={BAND_TONES.mid} step={0.1} />
          <DeviceKnob ctl={ctl} id="mid_frequency_hz" label={t("device.mid")} format={formatHz} logarithmic fallback={1000} tone={BAND_TONES.mid} step={1} />
          <DeviceKnob ctl={ctl} id="high_gain_db" label={bandLabels.high} format={(v) => formatDb(v)} size="large" centerSnap tone={BAND_TONES.high} step={0.1} />
        </div>
        <div className="device-meter-pair">
          <LevelMeter label={t("device.input")} db={meters.inputDb} holdDb={meters.inputHoldDb} />
          <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
        </div>
      </div>
    </div>
  );
}
