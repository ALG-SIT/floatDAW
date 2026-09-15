import { useI18n } from "../../i18n";
import { DeviceKnob, DeviceScreen, DeviceSegmented, LevelMeter, useKeyGesture, useSvgDrag } from "./DeviceControls";
import type { DeviceController, ParamValues } from "./useDeviceController";
import type { DeviceMeters } from "./useEditorMeters";
import { clamp, dbToGain, formatDb, formatMs, formatPercent, logPosition, logValue, saturatorTransfer } from "./deviceMath";

export const SATURATOR_PARAMS = ["drive_db", "output_trim_db", "mix"] as const;
export const CHORUS_PARAMS = ["rate_hz", "depth_ms", "voices", "mix"] as const;

// ---------------------------------------------------------------------------
// Saturator

const SW = 600;
const SH = 260;
const HALF = 260;

/** Warm colour that heats up with drive, from the curve tone to hot orange. */
function heat(driveDb: number): string {
  const amount = clamp(driveDb / 36, 0, 1);
  const hue = 28 - amount * 18;
  const lightness = 72 - amount * 14;
  return `hsl(${hue.toFixed(0)} 85% ${lightness.toFixed(0)}%)`;
}

export function SaturatorDevice({ ctl, meters }: { ctl: DeviceController; meters: DeviceMeters }) {
  const { t } = useI18n();
  const drive = ctl.value("drive_db");
  const trim = ctl.value("output_trim_db");
  const mix = ctl.value("mix", 1);
  const tone = heat(drive);

  // Transfer curve square (left): input -1.25..1.25 → output.
  const box = { x: 20, y: 14, size: HALF - 28 };
  const tx = (v: number) => box.x + ((v + 1.25) / 2.5) * box.size;
  const ty = (v: number) => box.y + (1 - (clamp(v, -1.25, 1.25) + 1.25) / 2.5) * box.size;
  let transfer = "";
  for (let i = 0; i <= 120; i += 1) {
    const input = -1.25 + (i / 120) * 2.5;
    transfer += `${i === 0 ? "M" : "L"}${tx(input).toFixed(1)} ${ty(saturatorTransfer(input, drive, trim, mix)).toFixed(1)}`;
  }

  // Waveform demo (right): two cycles of a full-scale sine before and after.
  const wave = { x: HALF + 16, y: 14, w: SW - HALF - 30, h: SH - 44 };
  const wy = (v: number) => wave.y + wave.h / 2 - (clamp(v, -1.25, 1.25) / 1.25) * (wave.h / 2);
  let dry = "";
  let wet = "";
  for (let i = 0; i <= 200; i += 1) {
    const x = wave.x + (i / 200) * wave.w;
    const input = Math.sin((i / 200) * Math.PI * 4);
    dry += `${i === 0 ? "M" : "L"}${x.toFixed(1)} ${wy(input).toFixed(1)}`;
    wet += `${i === 0 ? "M" : "L"}${x.toFixed(1)} ${wy(saturatorTransfer(input, drive, trim, mix)).toFixed(1)}`;
  }

  const drag = useSvgDrag<{ start: number }>(ctl, {
    start: () => ({ start: drive }),
    move: (context, { dy }): ParamValues => ({ drive_db: Math.round(clamp(context.start - (dy / (SH - 40)) * 36, 0, 36) * 10) / 10 }),
  });
  const keys = useKeyGesture(ctl, (direction, fine, coarse): ParamValues | null => {
    if (direction === "left" || direction === "right") return null;
    const step = fine ? 0.1 : coarse ? 6 : 1;
    return { drive_db: clamp(drive + (direction === "up" ? step : -step), 0, 36) };
  });
  const liveAmplitude = meters.live && meters.inputDb > -60 ? clamp(dbToGain(meters.inputDb), 0, 1.25) : null;

  return (
    <div className="device-layout device-tone" style={{ ["--device-heat" as string]: tone }}>
      <div className="device-stage">
        <LevelMeter label={t("device.input")} db={meters.inputDb} holdDb={meters.inputHoldDb} />
        <DeviceScreen label={t("device.sat.display")} hint={t("device.sat.hint")}>
          <svg viewBox={`0 0 ${SW} ${SH}`} className="device-svg" data-testid="saturator-display" {...drag}>
            <rect x={box.x} y={box.y} width={box.size} height={box.size} className="device-plot-bg" />
            <line x1={tx(-1.25)} y1={ty(-1.25)} x2={tx(1.25)} y2={ty(1.25)} className="device-unity" />
            <line x1={box.x} x2={box.x + box.size} y1={ty(0)} y2={ty(0)} className="device-grid" />
            <line x1={tx(0)} x2={tx(0)} y1={box.y} y2={box.y + box.size} className="device-grid" />
            <path d={transfer} className="device-curve" stroke={tone} data-testid="saturator-curve" />
            {liveAmplitude !== null && (
              <circle cx={tx(liveAmplitude)} cy={ty(saturatorTransfer(liveAmplitude, drive, trim, mix))} r={5} className="comp-live-dot" />
            )}
            <rect x={wave.x} y={wave.y} width={wave.w} height={wave.h} className="device-plot-bg" />
            <line x1={wave.x} x2={wave.x + wave.w} y1={wy(0)} y2={wy(0)} className="device-grid" />
            <line x1={wave.x} x2={wave.x + wave.w} y1={wy(1)} y2={wy(1)} className="device-grid" />
            <line x1={wave.x} x2={wave.x + wave.w} y1={wy(-1)} y2={wy(-1)} className="device-grid" />
            <path d={dry} className="device-wave dry" />
            <path d={wet} className="device-wave wet" stroke={tone} />
            <g
              role="slider"
              tabIndex={0}
              className="device-handle"
              aria-label={t("device.drive")}
              aria-valuemin={0}
              aria-valuemax={36}
              aria-valuenow={Math.round(drive * 10) / 10}
              aria-valuetext={formatDb(drive)}
              {...keys}
            >
              <rect x={wave.x + wave.w - 88} y={wave.y + 6} width={82} height={18} rx={9} className="device-tab" />
              <text x={wave.x + wave.w - 47} y={wave.y + 19} textAnchor="middle" className="device-tab-text">
                {formatDb(drive)}
              </text>
            </g>
          </svg>
        </DeviceScreen>
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
      </div>
      <div className="device-controls-row">
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="drive_db" label={t("device.drive")} format={(v) => formatDb(v)} size="large" step={0.1} tone={tone} />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="output_trim_db" label={t("device.trim")} format={(v) => formatDb(v)} centerSnap step={0.1} />
          <DeviceKnob ctl={ctl} id="mix" label={t("device.mix")} format={formatPercent} fallback={1} step={0.01} />
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Chorus

const CW = 600;
const CH = 250;
const CP = { left: 44, right: 12, top: 14, bottom: 26 };
/** Centre delay of every chorus voice in `float-dsp` (12 ms). */
const CHORUS_BASE_MS = 12;
const CHORUS_WINDOW_S = 4;
const VOICE_TONES = ["#6fc3d9", "#e3b25a", "#c792d8"];

export function ChorusDevice({ ctl, meters }: { ctl: DeviceController; meters: DeviceMeters }) {
  const { t } = useI18n();
  const rate = ctl.value("rate_hz", 0.8);
  const depth = ctl.value("depth_ms", 6);
  const voices = Math.round(ctl.value("voices", 3)) >= 3 ? 3 : 2;
  const plotW = CW - CP.left - CP.right;
  const plotH = CH - CP.top - CP.bottom;
  const maxMs = CHORUS_BASE_MS + 20;
  const yMs = (ms: number) => CP.top + (1 - clamp(ms, 0, maxMs) / maxMs) * plotH;
  const paths = Array.from({ length: voices }, (_, voice) => {
    let d = "";
    for (let i = 0; i <= 480; i += 1) {
      const seconds = (i / 480) * CHORUS_WINDOW_S;
      const ms = CHORUS_BASE_MS + depth * Math.sin(2 * Math.PI * (rate * seconds + voice / voices));
      d += `${i === 0 ? "M" : "L"}${(CP.left + (i / 480) * plotW).toFixed(1)} ${yMs(ms).toFixed(1)}`;
    }
    return d;
  });
  const drag = useSvgDrag<{ rate: number; depth: number; axis: "x" | "y" | null }>(ctl, {
    start: () => ({ rate, depth, axis: null }),
    move: (context, { dx, dy }): ParamValues => {
      // Lock to the first clear direction so one gesture edits one parameter.
      if (context.axis === null && Math.hypot(dx, dy) > 4) context.axis = Math.abs(dx) >= Math.abs(dy) ? "x" : "y";
      if (context.axis === "x") return { rate_hz: Math.round(logValue(logPosition(context.rate, 0.05, 8) + dx / plotW, 0.05, 8) * 100) / 100 };
      if (context.axis === "y") return { depth_ms: Math.round(clamp(context.depth - (dy / plotH) * maxMs, 0.1, 20) * 10) / 10 };
      return {};
    },
  });
  const keys = useKeyGesture(ctl, (direction, fine): ParamValues | null => {
    if (direction === "left" || direction === "right") {
      const factor = fine ? 1.02 : 1.12;
      return { rate_hz: clamp(direction === "right" ? rate * factor : rate / factor, 0.05, 8) };
    }
    const step = fine ? 0.1 : 1;
    return { depth_ms: clamp(depth + (direction === "up" ? step : -step), 0.1, 20) };
  });
  return (
    <div className="device-layout device-tone">
      <div className="device-stage">
        <LevelMeter label={t("device.input")} db={meters.inputDb} holdDb={meters.inputHoldDb} />
        <DeviceScreen label={t("device.chorus.display")} hint={t("device.chorus.hint")}>
          <svg viewBox={`0 0 ${CW} ${CH}`} className="device-svg" data-testid="chorus-display" {...drag}>
            <rect x={CP.left} y={CP.top} width={plotW} height={plotH} className="device-plot-bg" />
            {[0, 1, 2, 3, 4].map((second) => (
              <g key={second}>
                <line x1={CP.left + (second / CHORUS_WINDOW_S) * plotW} x2={CP.left + (second / CHORUS_WINDOW_S) * plotW} y1={CP.top} y2={CH - CP.bottom} className="device-grid" />
                <text x={CP.left + (second / CHORUS_WINDOW_S) * plotW} y={CH - 9} textAnchor="middle" className="device-axis-text">{second} s</text>
              </g>
            ))}
            {[0, 12, 24].map((ms) => (
              <g key={ms}>
                <line x1={CP.left} x2={CW - CP.right} y1={yMs(ms)} y2={yMs(ms)} className={ms === CHORUS_BASE_MS ? "device-grid strong" : "device-grid"} />
                <text x={CP.left - 6} y={yMs(ms) + 3} textAnchor="end" className="device-axis-text">{ms} ms</text>
              </g>
            ))}
            <rect x={CP.left} y={yMs(CHORUS_BASE_MS + depth)} width={plotW} height={Math.max(0, yMs(CHORUS_BASE_MS - depth) - yMs(CHORUS_BASE_MS + depth))} className="chorus-depth-band" />
            {paths.map((d, voice) => (
              <path key={voice} d={d} className="device-wave voice" stroke={VOICE_TONES[voice]} data-testid="chorus-voice" />
            ))}
            <g
              role="slider"
              tabIndex={0}
              className="device-handle"
              aria-label={`${t("device.rate")} / ${t("device.depth")}`}
              aria-valuenow={Math.round(rate * 100) / 100}
              aria-valuetext={`${rate.toFixed(2)} Hz, ${formatMs(depth)}`}
              {...keys}
            >
              <rect x={CW - CP.right - 150} y={CP.top + 6} width={144} height={18} rx={9} className="device-tab" />
              <text x={CW - CP.right - 78} y={CP.top + 19} textAnchor="middle" className="device-tab-text">
                {rate.toFixed(2)} Hz · ±{formatMs(depth)}
              </text>
            </g>
          </svg>
        </DeviceScreen>
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
      </div>
      <div className="device-controls-row">
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="rate_hz" label={t("device.rate")} format={(v) => `${v.toFixed(2)} Hz`} size="large" logarithmic fallback={0.8} step={0.01} />
          <DeviceKnob ctl={ctl} id="depth_ms" label={t("device.depth")} format={formatMs} size="large" fallback={6} step={0.1} />
        </div>
        <div className="device-knob-group column">
          <span className="device-knob-label">{t("device.voices")}</span>
          <DeviceSegmented ctl={ctl} id="voices" label={t("device.voices")} fallback={3} options={[{ value: 2, label: "2" }, { value: 3, label: "3" }]} />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="mix" label={t("device.mix")} format={formatPercent} fallback={0.35} step={0.01} />
        </div>
      </div>
    </div>
  );
}
