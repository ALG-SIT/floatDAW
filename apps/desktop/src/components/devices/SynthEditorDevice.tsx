import { useI18n } from "../../i18n";
import { SYNTH_DEFAULTS, SYNTH_PRESETS, SYNTH_WAVEFORMS } from "../SynthDevice";
import { DeviceKnob, DeviceScreen, LevelMeter, useKeyGesture, useSvgDrag } from "./DeviceControls";
import type { DeviceController, ParamValues } from "./useDeviceController";
import type { DeviceMeters } from "./useEditorMeters";
import {
  ANALYZER_MAX_HZ,
  ANALYZER_MIN_HZ,
  clamp,
  envelopeMs,
  envelopeWidth,
  formatDb,
  formatHz,
  formatMs,
  formatPercent,
  logPosition,
  logValue,
  synthFilterDb,
} from "./deviceMath";

const WAVE_ICONS: Record<(typeof SYNTH_WAVEFORMS)[number], string> = {
  sine: "M2 12 C6 2 10 2 14 12 S22 22 26 12",
  triangle: "M2 12 L8 3 L20 21 L26 12",
  saw: "M2 18 L14 4 L14 20 L26 6",
  square: "M2 18 L2 5 L14 5 L14 19 L26 19 L26 6",
};

const v = (ctl: DeviceController, id: string) => ctl.value(id, SYNTH_DEFAULTS[id] ?? 0);

// ---------------------------------------------------------------------------
// Envelope

const EW = 360;
const EH = 190;
const EP = { left: 12, right: 12, top: 18, bottom: 12 };
const SEGMENT = (EW - EP.left - EP.right) / 4;
const LIMITS = { attack_ms: 5000, decay_ms: 5000, release_ms: 10000 } as const;

function EnvelopeEditor({ ctl }: { ctl: DeviceController }) {
  const { t } = useI18n();
  const attack = v(ctl, "attack_ms");
  const decay = v(ctl, "decay_ms");
  const sustain = v(ctl, "sustain");
  const release = v(ctl, "release_ms");
  const top = EP.top;
  const bottom = EH - EP.bottom;
  const ySustain = bottom - sustain * (bottom - top);
  const x1 = EP.left + envelopeWidth(attack, LIMITS.attack_ms) * SEGMENT;
  const x2 = x1 + envelopeWidth(decay, LIMITS.decay_ms) * SEGMENT;
  const x3 = x2 + SEGMENT * 0.7;
  const x4 = x3 + envelopeWidth(release, LIMITS.release_ms) * SEGMENT;
  const path = `M${EP.left} ${bottom}L${x1} ${top}L${x2} ${ySustain}L${x3} ${ySustain}L${x4} ${bottom}`;
  type Point = "attack" | "decay" | "release";
  const points: { id: Point; x: number; y: number }[] = [
    { id: "attack", x: x1, y: top },
    { id: "decay", x: x2, y: ySustain },
    { id: "release", x: x4, y: bottom },
  ];
  const msFrom = (id: keyof typeof LIMITS, width: number) => {
    const min = ctl.spec(id)?.minimum ?? 0.1;
    return Math.round(Math.max(min, envelopeMs(width, LIMITS[id])) * 10) / 10;
  };
  const drag = useSvgDrag<{ id: Point; x1: number; x2: number; x3: number; startX: number; startY: number }>(ctl, {
    start: (point) => {
      const nearest = points.reduce((best, candidate) =>
        Math.hypot(candidate.x - point.x, candidate.y - point.y) < Math.hypot(best.x - point.x, best.y - point.y) ? candidate : best,
      );
      return { id: nearest.id, x1, x2, x3, startX: nearest.x, startY: nearest.y };
    },
    move: (context, { dx, dy }): ParamValues => {
      const x = context.startX + dx;
      if (context.id === "attack") return { attack_ms: msFrom("attack_ms", (x - EP.left) / SEGMENT) };
      if (context.id === "decay") {
        return {
          decay_ms: msFrom("decay_ms", (x - context.x1) / SEGMENT),
          sustain: Math.round(clamp((bottom - (context.startY + dy)) / (bottom - top), 0, 1) * 100) / 100,
        };
      }
      return { release_ms: msFrom("release_ms", (x - context.x3) / SEGMENT) };
    },
  });
  const grow = (id: keyof typeof LIMITS, direction: string, fine: boolean): ParamValues => {
    const current = Math.max(v(ctl, id), 1);
    const factor = fine ? 1.02 : 1.15;
    const spec = ctl.spec(id);
    return { [id]: clamp(direction === "right" ? current * factor : current / factor, spec?.minimum ?? 0.1, spec?.maximum ?? LIMITS[id]) };
  };
  const attackKeys = useKeyGesture(ctl, (direction, fine): ParamValues | null => (direction === "left" || direction === "right" ? grow("attack_ms", direction, fine) : null));
  const decayKeys = useKeyGesture(ctl, (direction, fine) =>
    direction === "left" || direction === "right"
      ? grow("decay_ms", direction, fine)
      : { sustain: clamp(sustain + (direction === "up" ? 1 : -1) * (fine ? 0.01 : 0.05), 0, 1) },
  );
  const releaseKeys = useKeyGesture(ctl, (direction, fine): ParamValues | null => (direction === "left" || direction === "right" ? grow("release_ms", direction, fine) : null));
  const handleKeys = { attack: attackKeys, decay: decayKeys, release: releaseKeys };
  const labels: Record<Point, string> = {
    attack: `${t("device.attack")} ${formatMs(attack)}`,
    decay: `${t("device.decay")} ${formatMs(decay)}, ${t("device.sustain")} ${formatPercent(sustain)}`,
    release: `${t("device.release")} ${formatMs(release)}`,
  };
  return (
    <DeviceScreen label={t("device.synth.envelope")} hint={t("device.synth.envelopeHint")}>
      <svg viewBox={`0 0 ${EW} ${EH}`} className="device-svg" data-testid="synth-envelope" {...drag}>
        <rect x={EP.left} y={top} width={EW - EP.left - EP.right} height={bottom - top} className="device-plot-bg" />
        <line x1={x3} x2={x3} y1={top} y2={bottom} className="device-grid" />
        <path d={`${path}Z`} className="device-envelope-fill" />
        <path d={path} className="device-curve" />
        {points.map((point) => (
          <g key={point.id} role="slider" tabIndex={0} className="device-handle" aria-label={labels[point.id]} aria-valuetext={labels[point.id]} {...handleKeys[point.id]}>
            <circle cx={point.x} cy={point.y} r={8} className="device-handle-dot" />
          </g>
        ))}
        <text x={x1 + 12} y={top + 4} className="device-value-text small">{formatMs(attack)}</text>
        <text x={x2 + 10} y={ySustain + 20} className="device-value-text small">{formatMs(decay)}</text>
        <text x={x3} y={ySustain - 8} textAnchor="end" className="device-value-text small">{formatPercent(sustain)}</text>
        <text x={x4 + 12} y={bottom - 6} className="device-value-text small">{formatMs(release)}</text>
      </svg>
    </DeviceScreen>
  );
}

// ---------------------------------------------------------------------------
// Filter

const FW = 360;
const FH = 190;
const FP = { left: 12, right: 12, top: 12, bottom: 22 };
const F_TOP_DB = 24;
const F_FLOOR_DB = -36;
const fX = (hz: number) => FP.left + logPosition(hz, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ) * (FW - FP.left - FP.right);
const fY = (db: number) => FP.top + (1 - (clamp(db, F_FLOOR_DB, F_TOP_DB) - F_FLOOR_DB) / (F_TOP_DB - F_FLOOR_DB)) * (FH - FP.top - FP.bottom);
const F_SPAN_Y = FH - FP.top - FP.bottom;

function FilterEditor({ ctl }: { ctl: DeviceController }) {
  const { t } = useI18n();
  const cutoff = v(ctl, "filter_cutoff_hz");
  const resonance = v(ctl, "filter_resonance");
  const envAmount = v(ctl, "filter_env_amount");
  const curve = (centre: number) => {
    let d = "";
    for (let i = 0; i <= 160; i += 1) {
      const hz = logValue(i / 160, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ);
      d += `${i === 0 ? "M" : "L"}${fX(hz).toFixed(1)} ${fY(synthFilterDb(hz, centre, resonance)).toFixed(1)}`;
    }
    return d;
  };
  const peakDb = synthFilterDb(cutoff, cutoff, resonance);
  // Full-level envelope sweeps the cutoff by up to ±5 octaves (float-dsp PolySynth).
  const swept = clamp(cutoff * 2 ** (envAmount * 5), ANALYZER_MIN_HZ, ANALYZER_MAX_HZ);
  const drag = useSvgDrag<{ cutoff: number; resonance: number; peakY: number }>(ctl, {
    start: () => ({ cutoff, resonance, peakY: fY(peakDb) }),
    move: (context, { dx, dy }): ParamValues => {
      const hz = logValue(logPosition(context.cutoff, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ) + dx / (FW - FP.left - FP.right), ANALYZER_MIN_HZ, ANALYZER_MAX_HZ);
      // Peak height at the cutoff is 1/k, where k = 2 − 1.9·resonance.
      const db = F_FLOOR_DB + (1 - (context.peakY + dy - FP.top) / F_SPAN_Y) * (F_TOP_DB - F_FLOOR_DB);
      const k = clamp(10 ** (-db / 20), 0.1, 2);
      return { filter_cutoff_hz: Math.round(clamp(hz, 20, 20000)), filter_resonance: Math.round(clamp((2 - k) / 1.9, 0, 1) * 100) / 100 };
    },
  });
  const keys = useKeyGesture(ctl, (direction, fine): ParamValues | null => {
    if (direction === "left" || direction === "right") {
      const factor = fine ? 1.01 : 1.08;
      return { filter_cutoff_hz: clamp(Math.round(direction === "right" ? cutoff * factor : cutoff / factor), 20, 20000) };
    }
    return { filter_resonance: clamp(resonance + (direction === "up" ? 1 : -1) * (fine ? 0.01 : 0.05), 0, 1) };
  });
  return (
    <DeviceScreen label={t("device.synth.filter")} hint={t("device.synth.filterHint")}>
      <svg viewBox={`0 0 ${FW} ${FH}`} className="device-svg" data-testid="synth-filter" {...drag}>
        <rect x={FP.left} y={FP.top} width={FW - FP.left - FP.right} height={F_SPAN_Y} className="device-plot-bg" />
        {[100, 1000, 10000].map((hz) => (
          <g key={hz}>
            <line x1={fX(hz)} x2={fX(hz)} y1={FP.top} y2={FH - FP.bottom} className="device-grid" />
            <text x={fX(hz)} y={FH - 7} textAnchor="middle" className="device-axis-text">{hz >= 1000 ? `${hz / 1000}k` : hz}</text>
          </g>
        ))}
        <line x1={FP.left} x2={FW - FP.right} y1={fY(0)} y2={fY(0)} className="device-grid strong" />
        {Math.abs(envAmount) > 0.01 && <path d={curve(swept)} className="synth-filter-sweep" data-testid="synth-filter-sweep" />}
        <path d={`${curve(cutoff)}L${FW - FP.right} ${FH - FP.bottom}L${FP.left} ${FH - FP.bottom}Z`} className="device-envelope-fill" />
        <path d={curve(cutoff)} className="device-curve" />
        <g
          role="slider"
          tabIndex={0}
          className="device-handle"
          aria-label={`${t("device.cutoff")} / ${t("device.resonance")}`}
          aria-valuetext={`${formatHz(cutoff)}, ${formatPercent(resonance)}`}
          {...keys}
        >
          <circle cx={fX(cutoff)} cy={fY(peakDb)} r={8} className="device-handle-dot" />
        </g>
        <text x={clamp(fX(cutoff), 40, FW - 40)} y={Math.max(FP.top + 10, fY(peakDb) - 12)} textAnchor="middle" className="device-value-text small">
          {formatHz(cutoff)}
        </text>
      </svg>
    </DeviceScreen>
  );
}

// ---------------------------------------------------------------------------

export function SynthEditorDevice({ ctl, meters }: { ctl: DeviceController; meters: DeviceMeters }) {
  const { t } = useI18n();
  const waveform = Math.round(v(ctl, "waveform"));
  return (
    <div className="device-layout device-synth synth-editor">
      <div className="device-synth-top">
        <div className="synth-section">
          <span className="device-knob-label">{t("device.synth.oscillator")}</span>
          <div className="synth-waveforms device-segmented" role="radiogroup" aria-label={t("synth.waveform")}>
            {SYNTH_WAVEFORMS.map((name, index) => (
              <button
                key={name}
                type="button"
                role="radio"
                aria-checked={waveform === index}
                className={waveform === index ? "active" : ""}
                onClick={() => void ctl.commit({ waveform: index })}
              >
                <svg viewBox="0 0 28 24" aria-hidden="true" className="device-wave-icon">
                  <path d={WAVE_ICONS[name]} />
                </svg>
                {t(`synth.waveform.${name}`)}
              </button>
            ))}
          </div>
        </div>
        <div className="synth-presets">
          <span className="device-knob-label">{t("synth.presets")}</span>
          {SYNTH_PRESETS.map((preset) => (
            <button key={preset.id} type="button" onClick={() => void ctl.commit({ ...preset.values })}>
              {t(`synth.preset.${preset.id}`)}
            </button>
          ))}
        </div>
      </div>
      <div className="device-stage synth-stage">
        <EnvelopeEditor ctl={ctl} />
        <FilterEditor ctl={ctl} />
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
      </div>
      <div className="device-controls-row">
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="attack_ms" label={t("device.attack")} format={formatMs} logarithmic fallback={SYNTH_DEFAULTS.attack_ms} size="small" />
          <DeviceKnob ctl={ctl} id="decay_ms" label={t("device.decay")} format={formatMs} logarithmic fallback={SYNTH_DEFAULTS.decay_ms} size="small" />
          <DeviceKnob ctl={ctl} id="sustain" label={t("device.sustain")} format={formatPercent} fallback={SYNTH_DEFAULTS.sustain} size="small" step={0.01} />
          <DeviceKnob ctl={ctl} id="release_ms" label={t("device.release")} format={formatMs} logarithmic fallback={SYNTH_DEFAULTS.release_ms} size="small" />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="filter_cutoff_hz" label={t("device.cutoff")} format={formatHz} logarithmic fallback={SYNTH_DEFAULTS.filter_cutoff_hz} size="small" step={1} />
          <DeviceKnob ctl={ctl} id="filter_resonance" label={t("device.resonance")} format={formatPercent} fallback={SYNTH_DEFAULTS.filter_resonance} size="small" step={0.01} />
          <DeviceKnob ctl={ctl} id="filter_env_amount" label={t("device.envAmount")} format={(value) => `${value > 0 ? "+" : ""}${Math.round(value * 100)}%`} fallback={SYNTH_DEFAULTS.filter_env_amount} size="small" centerSnap step={0.01} />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="velocity_sensitivity" label={t("device.velocity")} format={formatPercent} fallback={SYNTH_DEFAULTS.velocity_sensitivity} size="small" step={0.01} />
          <DeviceKnob ctl={ctl} id="gain_db" label={t("device.gain")} format={(value) => formatDb(value)} fallback={SYNTH_DEFAULTS.gain_db} size="small" step={0.1} />
        </div>
      </div>
    </div>
  );
}
