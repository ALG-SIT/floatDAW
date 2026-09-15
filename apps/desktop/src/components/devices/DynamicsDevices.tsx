import { useI18n } from "../../i18n";
import { DeviceKnob, DeviceScreen, LevelMeter, NeedleMeter, ReductionMeter, useKeyGesture, useSvgDrag } from "./DeviceControls";
import type { DeviceController, ParamValues } from "./useDeviceController";
import type { DeviceMeters } from "./useEditorMeters";
import {
  GATE_HYSTERESIS_DB,
  clamp,
  compressorOutputDb,
  envelopeMs,
  envelopeWidth,
  formatDb,
  formatMs,
  formatRatio,
  linPosition,
} from "./deviceMath";

export const COMPRESSOR_PARAMS = ["threshold_db", "ratio", "attack_ms", "release_ms", "makeup_gain_db"] as const;
export const LIMITER_PARAMS = ["ceiling_db", "release_ms", "lookahead_ms"] as const;
export const GATE_PARAMS = ["threshold_db", "attack_ms", "hold_ms", "release_ms"] as const;

function historyPath(values: readonly number[], length: number, x0: number, width: number, yOf: (value: number) => number, baseline: number): string {
  if (values.length === 0) return "";
  const step = width / Math.max(1, length - 1);
  const offset = length - values.length;
  let d = `M${(x0 + offset * step).toFixed(1)} ${baseline}`;
  values.forEach((value, index) => {
    d += `L${(x0 + (offset + index) * step).toFixed(1)} ${yOf(value).toFixed(1)}`;
  });
  return `${d}L${(x0 + (length - 1) * step).toFixed(1)} ${baseline}Z`;
}

// ---------------------------------------------------------------------------
// Compressor

const TC = 300;
const TC_PAD = { left: 30, right: 10, top: 10, bottom: 26 };
const TC_MIN = -60;
const TC_MAX = 6;
const tcX = (db: number) => TC_PAD.left + linPosition(db, TC_MIN, TC_MAX) * (TC - TC_PAD.left - TC_PAD.right);
const tcY = (db: number) => TC - TC_PAD.bottom - linPosition(db, TC_MIN, TC_MAX) * (TC - TC_PAD.top - TC_PAD.bottom);
const tcDb = (px: number) => TC_MIN + ((px - TC_PAD.left) / (TC - TC_PAD.left - TC_PAD.right)) * (TC_MAX - TC_MIN);
const tcDbFromY = (py: number) => TC_MIN + ((TC - TC_PAD.bottom - py) / (TC - TC_PAD.top - TC_PAD.bottom)) * (TC_MAX - TC_MIN);
const TC_SPAN = TC - TC_PAD.left - TC_PAD.right;

export function CompressorDevice({ ctl, meters }: { ctl: DeviceController; meters: DeviceMeters }) {
  const { t } = useI18n();
  const threshold = ctl.value("threshold_db", -18);
  const ratio = ctl.value("ratio", 4);
  const makeup = ctl.value("makeup_gain_db");
  const curveAt = (input: number) => compressorOutputDb(input, threshold, ratio, makeup);
  const path = [TC_MIN, threshold, TC_MAX].map((db, index) => `${index === 0 ? "M" : "L"}${tcX(db).toFixed(1)} ${tcY(curveAt(db)).toFixed(1)}`).join("");

  const drag = useSvgDrag<{ kind: "threshold"; start: number } | { kind: "ratio" }>(ctl, {
    start: (point) => {
      const knee = { x: tcX(threshold), y: tcY(curveAt(threshold)) };
      if (Math.hypot(point.x - knee.x, point.y - knee.y) < 16 || point.x < knee.x) return { kind: "threshold", start: threshold };
      return { kind: "ratio" };
    },
    move: (context, { dx, point }): ParamValues => {
      if (context.kind === "threshold") {
        return { threshold_db: Math.round(clamp(context.start + (dx / TC_SPAN) * (TC_MAX - TC_MIN), -60, 0) * 10) / 10 };
      }
      const input = Math.max(tcDb(point.x), threshold + 1);
      const above = tcDbFromY(point.y) - makeup - threshold;
      const next = above <= 0.05 ? 20 : (input - threshold) / above;
      return { ratio: Math.round(clamp(next, 1, 20) * 10) / 10 };
    },
  });
  const kneeKeys = useKeyGesture(ctl, (direction, fine, coarse): ParamValues | null => {
    if (direction === "left" || direction === "right") {
      const step = fine ? 0.1 : coarse ? 6 : 1;
      return { threshold_db: clamp(threshold + (direction === "right" ? step : -step), -60, 0) };
    }
    const step = fine ? 0.1 : coarse ? 2 : 0.5;
    return { ratio: clamp(ratio + (direction === "up" ? -step : step), 1, 20) };
  });

  const liveInput = meters.live && meters.inputDb > TC_MIN ? meters.inputDb : null;
  return (
    <div className="device-layout device-dynamics">
      <div className="device-stage">
        <LevelMeter label={t("device.input")} db={meters.inputDb} holdDb={meters.inputHoldDb} markerDb={threshold} />
        <DeviceScreen label={t("device.comp.display")} hint={t("device.comp.hint")} className="square" idleText={t("device.idle")} live={meters.live}>
          <svg viewBox={`0 0 ${TC} ${TC}`} className="device-svg" data-testid="comp-display" {...drag}>
            <rect x={TC_PAD.left} y={TC_PAD.top} width={TC_SPAN} height={TC - TC_PAD.top - TC_PAD.bottom} className="device-plot-bg" />
            {[-48, -36, -24, -12, 0].map((db) => (
              <g key={db}>
                <line x1={tcX(db)} x2={tcX(db)} y1={TC_PAD.top} y2={TC - TC_PAD.bottom} className={db === 0 ? "device-grid strong" : "device-grid"} />
                <line x1={TC_PAD.left} x2={TC - TC_PAD.right} y1={tcY(db)} y2={tcY(db)} className={db === 0 ? "device-grid strong" : "device-grid"} />
                <text x={tcX(db)} y={TC - 10} textAnchor="middle" className="device-axis-text">{db}</text>
                <text x={TC_PAD.left - 5} y={tcY(db) + 3} textAnchor="end" className="device-axis-text">{db}</text>
              </g>
            ))}
            <line x1={tcX(TC_MIN)} y1={tcY(TC_MIN)} x2={tcX(TC_MAX)} y2={tcY(TC_MAX)} className="device-unity" />
            <rect x={tcX(threshold)} y={TC_PAD.top} width={tcX(TC_MAX) - tcX(threshold)} height={TC - TC_PAD.top - TC_PAD.bottom} className="comp-zone" />
            <line x1={tcX(threshold)} x2={tcX(threshold)} y1={TC_PAD.top} y2={TC - TC_PAD.bottom} className="comp-threshold" />
            <path d={path} className="device-curve" data-testid="comp-curve" />
            {liveInput !== null && (
              <g className="comp-live" data-testid="comp-live-dot">
                {liveInput > threshold && <line x1={tcX(liveInput)} x2={tcX(liveInput)} y1={tcY(liveInput + makeup)} y2={tcY(curveAt(liveInput))} className="comp-reduction-line" />}
                <circle cx={tcX(liveInput)} cy={tcY(curveAt(liveInput))} r={5} className="comp-live-dot" />
              </g>
            )}
            <g
              role="slider"
              tabIndex={0}
              className="device-handle"
              aria-label={`${t("device.threshold")} / ${t("device.ratio")}`}
              aria-valuemin={-60}
              aria-valuemax={0}
              aria-valuenow={Math.round(threshold * 10) / 10}
              aria-valuetext={`${formatDb(threshold)}, ${formatRatio(ratio)}`}
              {...kneeKeys}
            >
              <circle cx={tcX(threshold)} cy={tcY(curveAt(threshold))} r={9} className="device-handle-dot" />
            </g>
            <text x={tcX(TC_MAX) - 4} y={Math.max(TC_PAD.top + 12, tcY(curveAt(TC_MAX)) - 8)} textAnchor="end" className="device-value-text">
              {formatRatio(ratio)}
            </text>
          </svg>
        </DeviceScreen>
        <div className="device-side">
          <NeedleMeter label={t("device.gainReduction")} db={meters.gainReductionDb} />
          <GainHistory label={t("device.gainReduction")} values={meters.reductionHistory} />
        </div>
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
      </div>
      <div className="device-controls-row">
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="threshold_db" label={t("device.threshold")} format={(v) => formatDb(v, false)} size="large" fallback={-18} step={0.1} />
          <DeviceKnob ctl={ctl} id="ratio" label={t("device.ratio")} format={formatRatio} size="large" fallback={4} step={0.1} />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="attack_ms" label={t("device.attack")} format={formatMs} logarithmic fallback={10} />
          <DeviceKnob ctl={ctl} id="release_ms" label={t("device.release")} format={formatMs} logarithmic fallback={100} />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="makeup_gain_db" label={t("device.makeup")} format={(v) => formatDb(v)} centerSnap step={0.1} />
        </div>
      </div>
    </div>
  );
}

function GainHistory({ label, values, maxDb = 24 }: { label: string; values: readonly number[]; maxDb?: number }) {
  const width = 220;
  const height = 56;
  const d = historyPath(values, 120, 0, width, (value) => (clamp(value, 0, maxDb) / maxDb) * height, 0);
  return (
    <svg viewBox={`0 0 ${width} ${height}`} className="device-history" role="img" aria-label={label} preserveAspectRatio="none">
      <rect width={width} height={height} className="device-plot-bg" />
      {[3, 6, 12].map((db) => (
        <line key={db} x1={0} x2={width} y1={(db / maxDb) * height} y2={(db / maxDb) * height} className="device-grid" />
      ))}
      {d && <path d={d} className="device-history-reduction" />}
    </svg>
  );
}

// ---------------------------------------------------------------------------
// Limiter

const LW = 520;
const LH = 260;
const LP = { left: 34, right: 10, top: 10, bottom: 16 };
const L_MIN = -36;
const L_MAX = 6;
const lY = (db: number) => LP.top + (1 - linPosition(db, L_MIN, L_MAX)) * (LH - LP.top - LP.bottom);
const L_SPAN_Y = LH - LP.top - LP.bottom;

export function LimiterDevice({ ctl, meters }: { ctl: DeviceController; meters: DeviceMeters }) {
  const { t } = useI18n();
  const ceiling = ctl.value("ceiling_db", -1);
  const drag = useSvgDrag<{ start: number }>(ctl, {
    start: () => ({ start: ceiling }),
    move: (context, { dy }): ParamValues => ({ ceiling_db: Math.round(clamp(context.start - (dy / L_SPAN_Y) * (L_MAX - L_MIN), -24, 0) * 10) / 10 }),
  });
  const keys = useKeyGesture(ctl, (direction, fine, coarse): ParamValues | null => {
    if (direction === "left" || direction === "right") return null;
    const step = fine ? 0.1 : coarse ? 3 : 0.5;
    return { ceiling_db: clamp(ceiling + (direction === "up" ? step : -step), -24, 0) };
  });
  const plotW = LW - LP.left - LP.right;
  const input = historyPath(meters.inputHistory, 120, LP.left, plotW, lY, LH - LP.bottom);
  const reduction = historyPath(meters.reductionHistory, 120, LP.left, plotW, (db) => LP.top + (clamp(db, 0, 24) / 24) * L_SPAN_Y * 0.5, LP.top);
  return (
    <div className="device-layout device-dynamics">
      <div className="device-stage">
        <LevelMeter label={t("device.input")} db={meters.inputDb} holdDb={meters.inputHoldDb} />
        <DeviceScreen label={t("device.limiter.display")} hint={t("device.limiter.hint")} idleText={t("device.idle")} live={meters.live}>
          <svg viewBox={`0 0 ${LW} ${LH}`} className="device-svg" data-testid="limiter-display" {...drag}>
            <rect x={LP.left} y={LP.top} width={plotW} height={L_SPAN_Y} className="device-plot-bg" />
            {[-30, -24, -18, -12, -6, 0].map((db) => (
              <g key={db}>
                <line x1={LP.left} x2={LW - LP.right} y1={lY(db)} y2={lY(db)} className={db === 0 ? "device-grid strong" : "device-grid"} />
                <text x={LP.left - 5} y={lY(db) + 3} textAnchor="end" className="device-axis-text">{db}</text>
              </g>
            ))}
            {input && <path d={input} className="device-history-level" />}
            {reduction && <path d={reduction} className="device-history-reduction" />}
            <rect x={LP.left} y={LP.top} width={plotW} height={Math.max(0, lY(ceiling) - LP.top)} className="limiter-over" />
            <g
              role="slider"
              tabIndex={0}
              className="device-handle"
              aria-label={t("device.ceiling")}
              aria-valuemin={-24}
              aria-valuemax={0}
              aria-valuenow={Math.round(ceiling * 10) / 10}
              aria-valuetext={formatDb(ceiling)}
              {...keys}
            >
              <line x1={LP.left} x2={LW - LP.right} y1={lY(ceiling)} y2={lY(ceiling)} className="limiter-ceiling" data-testid="limiter-ceiling" />
              <rect x={LW - LP.right - 78} y={lY(ceiling) - 18} width={76} height={16} rx={8} className="device-tab" />
              <text x={LW - LP.right - 40} y={lY(ceiling) - 6.5} textAnchor="middle" className="device-tab-text">
                {formatDb(ceiling)}
              </text>
            </g>
          </svg>
        </DeviceScreen>
        <ReductionMeter label={t("device.gainReduction")} shortLabel="GR" db={meters.gainReductionDb} />
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} markerDb={ceiling} />
      </div>
      <div className="device-controls-row">
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="ceiling_db" label={t("device.ceiling")} format={(v) => formatDb(v)} size="large" fallback={-1} step={0.1} />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="release_ms" label={t("device.release")} format={formatMs} logarithmic fallback={100} />
          <DeviceKnob ctl={ctl} id="lookahead_ms" label={t("device.lookahead")} format={formatMs} fallback={5} step={0.1} />
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Gate

const GW = 420;
const GH = 240;
const GP = { left: 34, right: 8, top: 10, bottom: 14 };
const G_MIN = -80;
const G_MAX = 0;
const gY = (db: number) => GP.top + (1 - linPosition(db, G_MIN, G_MAX)) * (GH - GP.top - GP.bottom);
const G_SPAN_Y = GH - GP.top - GP.bottom;

const EW = 300;
const EH = 230;
const EP = { left: 64, right: 60, top: 28, bottom: 14 };
const E_SEGMENT = (EW - EP.left - EP.right) / 3;
const ENVELOPE_LIMITS = { attack_ms: 100, hold_ms: 1000, release_ms: 2000 } as const;
type EnvelopeParam = keyof typeof ENVELOPE_LIMITS;

export function GateDevice({ ctl, meters }: { ctl: DeviceController; meters: DeviceMeters }) {
  const { t } = useI18n();
  const threshold = ctl.value("threshold_db", -45);
  const attack = ctl.value("attack_ms", 2);
  const hold = ctl.value("hold_ms", 50);
  const release = ctl.value("release_ms", 150);
  const open = meters.live && meters.gainReductionDb < 6;

  const levelDrag = useSvgDrag<{ start: number }>(ctl, {
    start: () => ({ start: threshold }),
    move: (context, { dy }): ParamValues => ({ threshold_db: Math.round(clamp(context.start - (dy / G_SPAN_Y) * (G_MAX - G_MIN), -80, 0) * 10) / 10 }),
  });
  const thresholdKeys = useKeyGesture(ctl, (direction, fine, coarse): ParamValues | null => {
    if (direction === "left" || direction === "right") return null;
    const step = fine ? 0.1 : coarse ? 6 : 1;
    return { threshold_db: clamp(threshold + (direction === "up" ? step : -step), -80, 0) };
  });

  // Envelope corners: attack end, hold end, release end.
  const x1 = EP.left + envelopeWidth(attack, ENVELOPE_LIMITS.attack_ms) * E_SEGMENT;
  const x2 = x1 + envelopeWidth(hold, ENVELOPE_LIMITS.hold_ms) * E_SEGMENT;
  const x3 = x2 + envelopeWidth(release, ENVELOPE_LIMITS.release_ms) * E_SEGMENT;
  const top = EP.top;
  const bottom = EH - EP.bottom;
  const corners: { id: EnvelopeParam; x: number; y: number; origin: number; label: string; value: number }[] = [
    { id: "attack_ms", x: x1, y: top, origin: EP.left, label: t("device.attack"), value: attack },
    { id: "hold_ms", x: x2, y: top, origin: x1, label: t("device.hold"), value: hold },
    { id: "release_ms", x: x3, y: bottom, origin: x2, label: t("device.release"), value: release },
  ];
  const envelopeDrag = useSvgDrag<{ id: EnvelopeParam; origin: number; startX: number }>(ctl, {
    start: (point) => {
      const nearest = corners.reduce((best, corner) => (Math.abs(corner.x - point.x) < Math.abs(best.x - point.x) ? corner : best));
      return { id: nearest.id, origin: nearest.origin, startX: nearest.x };
    },
    move: (context, { dx }): ParamValues => {
      const width = clamp((context.startX + dx - context.origin) / E_SEGMENT, 0, 1);
      const min = ctl.spec(context.id)?.minimum ?? 0;
      const ms = Math.max(min, envelopeMs(width, ENVELOPE_LIMITS[context.id]));
      return { [context.id]: Math.round(ms * 10) / 10 };
    },
  });
  const cornerKeys = {
    attack_ms: useKeyGesture(ctl, (direction, fine): ParamValues | null => envelopeStep(ctl, "attack_ms", direction, fine)),
    hold_ms: useKeyGesture(ctl, (direction, fine): ParamValues | null => envelopeStep(ctl, "hold_ms", direction, fine)),
    release_ms: useKeyGesture(ctl, (direction, fine): ParamValues | null => envelopeStep(ctl, "release_ms", direction, fine)),
  };

  const plotW = GW - GP.left - GP.right;
  const input = historyPath(meters.inputHistory, 120, GP.left, plotW, gY, GH - GP.bottom);
  return (
    <div className="device-layout device-dynamics">
      <div className="device-stage">
        <DeviceScreen label={t("device.gate.display")} hint={t("device.gate.hint")} idleText={t("device.idle")} live={meters.live}>
          <svg viewBox={`0 0 ${GW} ${GH}`} className="device-svg" data-testid="gate-display" {...levelDrag}>
            <rect x={GP.left} y={GP.top} width={plotW} height={G_SPAN_Y} className="device-plot-bg" />
            {[-72, -60, -48, -36, -24, -12].map((db) => (
              <g key={db}>
                <line x1={GP.left} x2={GW - GP.right} y1={gY(db)} y2={gY(db)} className="device-grid" />
                <text x={GP.left - 5} y={gY(db) + 3} textAnchor="end" className="device-axis-text">{db}</text>
              </g>
            ))}
            <rect x={GP.left} y={gY(threshold - GATE_HYSTERESIS_DB)} width={plotW} height={GH - GP.bottom - gY(threshold - GATE_HYSTERESIS_DB)} className="gate-closed-zone" />
            {input && <path d={input} className="device-history-level" />}
            <line x1={GP.left} x2={GW - GP.right} y1={gY(threshold - GATE_HYSTERESIS_DB)} y2={gY(threshold - GATE_HYSTERESIS_DB)} className="gate-close-line" />
            <g
              role="slider"
              tabIndex={0}
              className="device-handle"
              aria-label={t("device.threshold")}
              aria-valuemin={-80}
              aria-valuemax={0}
              aria-valuenow={Math.round(threshold * 10) / 10}
              aria-valuetext={formatDb(threshold)}
              {...thresholdKeys}
            >
              <line x1={GP.left} x2={GW - GP.right} y1={gY(threshold)} y2={gY(threshold)} className="gate-threshold" data-testid="gate-threshold" />
              <rect x={GW - GP.right - 78} y={gY(threshold) - 18} width={76} height={16} rx={8} className="device-tab" />
              <text x={GW - GP.right - 40} y={gY(threshold) - 6.5} textAnchor="middle" className="device-tab-text">
                {formatDb(threshold)}
              </text>
            </g>
          </svg>
        </DeviceScreen>
        <div className="device-side">
          <div className={`device-led-row ${open ? "open" : ""}`} role="status" data-testid="gate-state">
            <span className="device-led" aria-hidden="true" />
            {open ? t("device.gate.open") : t("device.gate.closed")}
          </div>
          <svg viewBox={`0 0 ${EW} ${EH}`} className="device-svg device-envelope" data-testid="gate-envelope" {...envelopeDrag}>
            <rect width={EW} height={EH} className="device-plot-bg" />
            <path d={`M${EP.left} ${bottom}L${x1} ${top}L${x2} ${top}L${x3} ${bottom}Z`} className="device-envelope-fill" />
            <path d={`M${EP.left} ${bottom}L${x1} ${top}L${x2} ${top}L${x3} ${bottom}`} className="device-curve" />
            {corners.map((corner) => (
              <g
                key={corner.id}
                role="slider"
                tabIndex={0}
                className="device-handle"
                aria-label={corner.label}
                aria-valuenow={Math.round(corner.value * 10) / 10}
                aria-valuetext={formatMs(corner.value)}
                {...cornerKeys[corner.id]}
              >
                <circle cx={corner.x} cy={corner.y} r={8} className="device-handle-dot" />
                <text
                  x={corner.id === "attack_ms" ? corner.x - 10 : corner.x + 10}
                  y={corner.id === "release_ms" ? bottom - 8 : top - 10}
                  textAnchor={corner.id === "attack_ms" ? "end" : "start"}
                  className="device-value-text small"
                >
                  {formatMs(corner.value)}
                </text>
              </g>
            ))}
          </svg>
        </div>
        <ReductionMeter label={t("device.gainReduction")} shortLabel="GR" db={Math.min(meters.gainReductionDb, 60)} maxDb={60} />
      </div>
      <div className="device-controls-row">
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="threshold_db" label={t("device.threshold")} format={(v) => formatDb(v, false)} size="large" fallback={-45} step={0.1} />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="attack_ms" label={t("device.attack")} format={formatMs} logarithmic fallback={2} />
          <DeviceKnob ctl={ctl} id="hold_ms" label={t("device.hold")} format={formatMs} fallback={50} step={1} />
          <DeviceKnob ctl={ctl} id="release_ms" label={t("device.release")} format={formatMs} logarithmic fallback={150} />
        </div>
      </div>
    </div>
  );
}

function envelopeStep(ctl: DeviceController, id: EnvelopeParam, direction: "up" | "down" | "left" | "right", fine: boolean) {
  const spec = ctl.spec(id);
  if (!spec) return null;
  const factor = fine ? 1.02 : 1.15;
  const current = Math.max(ctl.value(id), 0.5);
  const grow = direction === "right" || direction === "up";
  return { [id]: clamp(grow ? current * factor : current / factor, spec.minimum, spec.maximum) };
}
