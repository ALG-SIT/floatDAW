import { useI18n } from "../../i18n";
import { DeviceKnob, DeviceScreen, DeviceSegmented, DeviceSwitch, LevelMeter, useKeyGesture, useSvgDrag } from "./DeviceControls";
import type { DeviceController, ParamValues } from "./useDeviceController";
import type { DeviceMeters } from "./useEditorMeters";
import { DELAY_DIVISIONS, clamp, delayTaps, formatHz, formatMs, formatPercent, reverbDecaySeconds } from "./deviceMath";

export const DELAY_PARAMS = ["time_ms", "sync", "division", "feedback", "ping_pong", "damping_hz", "mix"] as const;
export const REVERB_PARAMS = ["predelay_ms", "room_size", "damping", "width", "mix"] as const;

type Axis = "x" | "y" | null;
const lockAxis = (context: { axis: Axis }, dx: number, dy: number) => {
  if (context.axis === null && Math.hypot(dx, dy) > 4) context.axis = Math.abs(dx) >= Math.abs(dy) ? "x" : "y";
  return context.axis;
};

// ---------------------------------------------------------------------------
// Delay

const DW = 640;
const DH = 250;
const DP = { left: 16, right: 12, top: 16, bottom: 26 };
const FREE_SPAN_MS = 2400;
const SYNC_SPAN_QUARTERS = 8;

export function DelayDevice({ ctl, meters }: { ctl: DeviceController; meters: DeviceMeters }) {
  const { t } = useI18n();
  const sync = ctl.value("sync") >= 0.5;
  const division = Math.round(ctl.value("division", 6));
  const time = ctl.value("time_ms", 375);
  const feedback = ctl.value("feedback", 0.35);
  const pingPong = ctl.value("ping_pong", 1) >= 0.5;
  const damping = ctl.value("damping_hz", 8000);
  const mix = ctl.value("mix", 0.3);
  const plotW = DW - DP.left - DP.right;
  const centre = DP.top + (DH - DP.top - DP.bottom) / 2;
  const half = (DH - DP.top - DP.bottom) / 2 - 4;
  const spacing = sync
    ? (DELAY_DIVISIONS[clamp(division, 0, DELAY_DIVISIONS.length - 1)].quarters / SYNC_SPAN_QUARTERS) * plotW
    : (time / FREE_SPAN_MS) * plotW;
  const taps = delayTaps(feedback, pingPong, damping, 40).filter((tap) => tap.index * spacing <= plotW);
  const tapScale = half * 0.85;
  // The handle rides the second echo: its position is 2 × time and its height is the feedback.
  const secondSide = pingPong ? 1 : -1;
  const handle = { x: DP.left + 2 * spacing, y: centre + secondSide * tapScale * feedback };

  const drag = useSvgDrag<{ axis: Axis; time: number; division: number; feedback: number }>(ctl, {
    start: () => ({ axis: null, time, division, feedback }),
    move: (context, { dx, dy }): ParamValues => {
      const axis = lockAxis(context, dx, dy);
      if (axis === "y") return { feedback: Math.round(clamp(context.feedback + (secondSide * dy) / tapScale, 0, 0.95) * 100) / 100 };
      if (axis !== "x") return {};
      if (!sync) return { time_ms: Math.round(clamp(context.time + (dx / 2 / plotW) * FREE_SPAN_MS, 1, 2000)) };
      // Snap the first echo to the nearest note length under the pointer.
      const startQuarters = DELAY_DIVISIONS[context.division]?.quarters ?? 1;
      const target = Math.max(startQuarters + (dx / 2 / plotW) * SYNC_SPAN_QUARTERS, 0);
      let best = 0;
      DELAY_DIVISIONS.forEach((entry, index) => {
        if (Math.abs(entry.quarters - target) < Math.abs(DELAY_DIVISIONS[best].quarters - target)) best = index;
      });
      return { division: best };
    },
  });
  const keys = useKeyGesture(ctl, (direction, fine): ParamValues | null => {
    if (direction === "up" || direction === "down") {
      return { feedback: clamp(feedback + (direction === "up" ? 1 : -1) * (fine ? 0.01 : 0.05), 0, 0.95) };
    }
    if (sync) return { division: clamp(division + (direction === "right" ? 1 : -1), 0, DELAY_DIVISIONS.length - 1) };
    const factor = fine ? 1.01 : 1.1;
    return { time_ms: clamp(Math.round(direction === "right" ? time * factor + 1 : time / factor), 1, 2000) };
  });

  const gridCount = sync ? SYNC_SPAN_QUARTERS : FREE_SPAN_MS / 200;
  const timeLabel = sync ? DELAY_DIVISIONS[clamp(division, 0, DELAY_DIVISIONS.length - 1)].label : formatMs(time);
  return (
    <div className="device-layout device-space">
      <div className="device-stage">
        <LevelMeter label={t("device.input")} db={meters.inputDb} holdDb={meters.inputHoldDb} />
        <DeviceScreen label={t("device.delay.display")} hint={t("device.delay.hint")}>
          <svg viewBox={`0 0 ${DW} ${DH}`} className="device-svg" data-testid="delay-display" {...drag}>
            <rect x={DP.left} y={DP.top} width={plotW} height={DH - DP.top - DP.bottom} className="device-plot-bg" />
            {Array.from({ length: gridCount + 1 }, (_, index) => {
              const x = DP.left + (index / gridCount) * plotW;
              const strong = sync ? index % 4 === 0 : index % 5 === 0;
              return (
                <g key={index}>
                  <line x1={x} x2={x} y1={DP.top} y2={DH - DP.bottom} className={strong ? "device-grid strong" : "device-grid"} />
                  {strong && (
                    <text x={x} y={DH - 9} textAnchor="middle" className="device-axis-text">
                      {sync ? `${index / 4 + 1}` : `${(index * 0.2).toFixed(1)} s`}
                    </text>
                  )}
                </g>
              );
            })}
            <line x1={DP.left} x2={DW - DP.right} y1={centre} y2={centre} className="device-grid strong" />
            <text x={DP.left + 4} y={DP.top + 12} className="device-axis-text">L</text>
            <text x={DP.left + 4} y={DH - DP.bottom - 4} className="device-axis-text">R</text>
            <rect x={DP.left - 2} y={centre - tapScale} width={5} height={tapScale * 2} className="delay-dry" style={{ opacity: 0.35 + 0.65 * (1 - mix) }} />
            {taps.map((tap) => {
              const x = DP.left + tap.index * spacing;
              const height = tapScale * tap.gain;
              const opacity = (0.35 + 0.65 * tap.brightness) * (0.45 + 0.55 * mix);
              const up = tap.side !== "right";
              const down = tap.side !== "left";
              return (
                <g key={tap.index} className="delay-tap" data-testid="delay-tap" style={{ opacity }}>
                  {up && <rect x={x - 3} y={centre - height} width={6} height={height} rx={2} />}
                  {down && <rect x={x - 3} y={centre} width={6} height={height} rx={2} />}
                </g>
              );
            })}
            <g
              role="slider"
              tabIndex={0}
              className="device-handle"
              aria-label={`${sync ? t("device.division") : t("device.time")} / ${t("device.feedback")}`}
              aria-valuetext={`${timeLabel}, ${formatPercent(feedback)}`}
              {...keys}
            >
              <circle cx={handle.x} cy={handle.y} r={8} className="device-handle-dot" data-testid="delay-handle" />
              <rect x={Math.min(handle.x + 12, DW - DP.right - 128)} y={DP.top + 6} width={122} height={18} rx={9} className="device-tab" />
              <text x={Math.min(handle.x + 12, DW - DP.right - 128) + 61} y={DP.top + 19} textAnchor="middle" className="device-tab-text">
                {timeLabel} · {formatPercent(feedback)}
              </text>
            </g>
          </svg>
        </DeviceScreen>
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
      </div>
      <div className="device-controls-row">
        <div className="device-knob-group column">
          <div className="device-switch-row">
            <DeviceSwitch ctl={ctl} id="sync" label={t("device.sync")} />
            <DeviceSwitch ctl={ctl} id="ping_pong" label={t("device.pingPong")} fallback={1} />
          </div>
          {sync ? (
            <DeviceSegmented
              ctl={ctl}
              id="division"
              label={t("device.division")}
              fallback={6}
              className="division-grid"
              options={DELAY_DIVISIONS.map((entry, index) => ({ value: index, label: entry.label }))}
            />
          ) : (
            <DeviceKnob ctl={ctl} id="time_ms" label={t("device.time")} format={formatMs} logarithmic fallback={375} step={1} />
          )}
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="feedback" label={t("device.feedback")} format={formatPercent} size="large" fallback={0.35} step={0.01} />
          <DeviceKnob ctl={ctl} id="damping_hz" label={t("device.damping")} format={formatHz} logarithmic fallback={8000} step={10} />
          <DeviceKnob ctl={ctl} id="mix" label={t("device.mix")} format={formatPercent} fallback={0.3} step={0.01} />
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Reverb

const RW = 640;
const RH = 250;
const RP = { left: 16, right: 12, top: 16, bottom: 26 };
const R_SPAN_S = 8;
/** Square-root time axis: a 20 ms predelay and an 8 s tail are both legible. */
const rX = (seconds: number) => RP.left + Math.sqrt(clamp(seconds, 0, R_SPAN_S) / R_SPAN_S) * (RW - RP.left - RP.right);
const rSeconds = (x: number) => ((clamp(x - RP.left, 0, RW - RP.left - RP.right) / (RW - RP.left - RP.right)) ** 2) * R_SPAN_S;

export function ReverbDevice({ ctl, meters }: { ctl: DeviceController; meters: DeviceMeters }) {
  const { t } = useI18n();
  const predelay = ctl.value("predelay_ms", 20);
  const size = ctl.value("room_size", 0.65);
  const damping = ctl.value("damping", 0.35);
  const width = ctl.value("width", 1);
  const mix = ctl.value("mix", 0.25);
  const decay = reverbDecaySeconds(size, damping);
  const floor = RH - RP.bottom;
  const peak = RP.top + 20;
  const tailHeight = (floor - peak) * (0.25 + 0.75 * mix);
  const start = predelay / 1000;

  const envelope = (rt60: number) => {
    let d = `M${rX(start).toFixed(1)} ${floor}`;
    for (let i = 0; i <= 160; i += 1) {
      const seconds = start + (i / 160) * (R_SPAN_S - start);
      const amplitude = 10 ** ((-3 * (seconds - start)) / Math.max(rt60, 0.01));
      d += `L${rX(seconds).toFixed(1)} ${(floor - tailHeight * amplitude).toFixed(1)}`;
    }
    return `${d}L${rX(R_SPAN_S)} ${floor}Z`;
  };

  const drag = useSvgDrag<{ kind: "predelay" | "tail"; axis: Axis; predelay: number; size: number; mix: number }>(ctl, {
    start: (point) => ({
      kind: Math.abs(point.x - rX(start)) < 12 ? "predelay" : "tail",
      axis: null,
      predelay,
      size,
      mix,
    }),
    move: (context, { dx, dy, point }): ParamValues => {
      if (context.kind === "predelay") return { predelay_ms: Math.round(clamp(rSeconds(point.x) * 1000, 0, 200)) };
      const axis = lockAxis(context, dx, dy);
      if (axis === "x") return { room_size: Math.round(clamp(context.size + dx / (RW * 0.6), 0, 1) * 100) / 100 };
      if (axis === "y") return { mix: Math.round(clamp(context.mix - dy / (floor - peak), 0, 1) * 100) / 100 };
      return {};
    },
  });
  const predelayKeys = useKeyGesture(ctl, (direction, fine): ParamValues | null => {
    if (direction === "up" || direction === "down") return null;
    return { predelay_ms: clamp(predelay + (direction === "right" ? 1 : -1) * (fine ? 1 : 5), 0, 200) };
  });
  const tailKeys = useKeyGesture(ctl, (direction, fine): ParamValues | null => {
    const step = fine ? 0.01 : 0.05;
    if (direction === "left" || direction === "right") return { room_size: clamp(size + (direction === "right" ? step : -step), 0, 1) };
    return { mix: clamp(mix + (direction === "up" ? step : -step), 0, 1) };
  });

  // Half-angle of the stereo fan, from nearly mono to wide.
  const spread = 6 + width * 64;
  return (
    <div className="device-layout device-space">
      <div className="device-stage">
        <LevelMeter label={t("device.input")} db={meters.inputDb} holdDb={meters.inputHoldDb} />
        <DeviceScreen
          label={t("device.reverb.display")}
          hint={t("device.reverb.hint")}
          footer={<span className="device-readout-chip">{t("device.reverb.decay", { seconds: decay.low.toFixed(1) })}</span>}
        >
          <svg viewBox={`0 0 ${RW} ${RH}`} className="device-svg" data-testid="reverb-display" {...drag}>
            <rect x={RP.left} y={RP.top} width={RW - RP.left - RP.right} height={floor - RP.top} className="device-plot-bg" />
            {[0.05, 0.2, 0.5, 1, 2, 4, 8].map((seconds) => (
              <g key={seconds}>
                <line x1={rX(seconds)} x2={rX(seconds)} y1={RP.top} y2={floor} className="device-grid" />
                <text x={rX(seconds)} y={RH - 9} textAnchor="middle" className="device-axis-text">
                  {seconds < 1 ? `${seconds * 1000} ms` : `${seconds} s`}
                </text>
              </g>
            ))}
            <path d={envelope(decay.low)} className="reverb-tail low" data-testid="reverb-tail" />
            <path d={envelope(decay.high)} className="reverb-tail high" />
            <rect x={rX(0) - 2} y={floor - (floor - peak) * (1 - mix * 0.6)} width={5} height={(floor - peak) * (1 - mix * 0.6)} className="delay-dry" />
            <g
              role="slider"
              tabIndex={0}
              className="device-handle"
              aria-label={t("device.predelay")}
              aria-valuemin={0}
              aria-valuemax={200}
              aria-valuenow={Math.round(predelay)}
              aria-valuetext={formatMs(predelay)}
              {...predelayKeys}
            >
              <line x1={rX(start)} x2={rX(start)} y1={RP.top} y2={floor} className="reverb-predelay" />
              <circle cx={rX(start)} cy={floor - tailHeight} r={8} className="device-handle-dot" />
            </g>
            <g
              role="slider"
              tabIndex={0}
              className="device-handle"
              aria-label={`${t("device.size")} / ${t("device.mix")}`}
              aria-valuetext={`${formatPercent(size)}, ${formatPercent(mix)}`}
              {...tailKeys}
            >
              {/* Sits where the low tail has fallen 20 dB, a point that stays on screen at every size. */}
              <circle cx={rX(start + decay.low / 3)} cy={floor - tailHeight * 0.1} r={7} className="device-handle-dot hollow" />
            </g>
            <g className="reverb-width" transform={`translate(${RW - RP.right - 64} ${RP.top + 46})`} aria-hidden="true">
              <path d={`M0 0 L${(-Math.sin((spread * Math.PI) / 180) * 34).toFixed(1)} ${(-Math.cos((spread * Math.PI) / 180) * 34).toFixed(1)} A34 34 0 0 1 ${(Math.sin((spread * Math.PI) / 180) * 34).toFixed(1)} ${(-Math.cos((spread * Math.PI) / 180) * 34).toFixed(1)} Z`} />
              <circle r={3} />
              <text y={16} textAnchor="middle" className="device-axis-text">
                {t("device.width")} {formatPercent(width)}
              </text>
            </g>
          </svg>
        </DeviceScreen>
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
      </div>
      <div className="device-controls-row">
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="room_size" label={t("device.size")} format={formatPercent} size="large" fallback={0.65} step={0.01} />
          <DeviceKnob ctl={ctl} id="predelay_ms" label={t("device.predelay")} format={formatMs} fallback={20} step={1} />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="damping" label={t("device.damping")} format={formatPercent} fallback={0.35} step={0.01} />
          <DeviceKnob ctl={ctl} id="width" label={t("device.width")} format={formatPercent} fallback={1} step={0.01} />
          <DeviceKnob ctl={ctl} id="mix" label={t("device.mix")} format={formatPercent} fallback={0.25} step={0.01} />
        </div>
      </div>
    </div>
  );
}
