import { DeviceHeaderControls } from "./DeviceFrame";
import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { PAN_ENTRY, formatPan } from "../../panUnits";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../../i18n";
import type { MessageKey } from "../../locales/en";
import type { DeviceProps } from "./BuiltinDeviceHost";
import { DeviceKnob, DeviceScreen, useKeyGesture, useSvgDrag } from "./DeviceControls";
import type { DeviceController, ParamValues } from "./useDeviceController";
import { clamp, formatDb, formatMs } from "./deviceMath";

/** Pads in kit order, matching `float_dsp::drum_synth::DRUM_PADS`. */
export const DRUM_PADS = [
  { id: "kick", note: 36, label: "drums.pad.kick" },
  { id: "snare", note: 38, label: "drums.pad.snare" },
  { id: "clap", note: 39, label: "drums.pad.clap" },
  { id: "closed_hat", note: 42, label: "drums.pad.closedHat" },
  { id: "open_hat", note: 46, label: "drums.pad.openHat" },
  { id: "low_tom", note: 41, label: "drums.pad.lowTom" },
  { id: "mid_tom", note: 45, label: "drums.pad.midTom" },
  { id: "high_tom", note: 48, label: "drums.pad.highTom" },
] as const satisfies readonly { id: string; note: number; label: MessageKey }[];

/** The layout only needs the kick to be present to prove this is the drum kit. */
export const DRUM_PARAMS = ["kick_gain_db", "kick_pan"] as const;

/** Top of the decay range: a sampled pad held here plays its sample whole. */
export const DRUM_DECAY_FULL_MS = 2000;

/** Velocity a keyboard-triggered pad sends: a solid hit, not a full-scale one. */
const KEY_VELOCITY = 110;
/** Softest velocity the bottom of a pad can send; below this nothing is audible. */
const MIN_POINTER_VELOCITY = 24;
const FLASH_MS = 180;
const PAD_TONES = ["#dc896c", "#d9b44a", "#c98bd1", "#6fb3c9", "#6fb3c9", "#7fbf8e", "#7fbf8e", "#7fbf8e"];

/** Documented defaults, used when the instance does not report a parameter. */
const DEFAULTS: Record<string, number> = {
  gain_db: -6,
  kick_gain_db: 0, snare_gain_db: -1, clap_gain_db: -4, closed_hat_gain_db: -8,
  open_hat_gain_db: -9, low_tom_gain_db: -3, mid_tom_gain_db: -3, high_tom_gain_db: -3,
  kick_decay_ms: 420, snare_decay_ms: 260, clap_decay_ms: 320, closed_hat_decay_ms: 70,
  open_hat_decay_ms: 420, low_tom_decay_ms: 420, mid_tom_decay_ms: 380, high_tom_decay_ms: 340,
  kick_tone: 0.5, snare_tone: 0.6, clap_tone: 0.5, closed_hat_tone: 0.6,
  open_hat_tone: 0.6, low_tom_tone: 0.2, mid_tom_tone: 0.2, high_tom_tone: 0.2,
  clap_pan: -0.15, closed_hat_pan: 0.2, open_hat_pan: 0.2, low_tom_pan: -0.3, high_tom_pan: 0.3,
};

const GAIN_FLOOR_DB = -60;
const GAIN_CEILING_DB = 12;

const W = 640;
const H = 220;
const P = { left: 16, right: W - 16, top: 14, bottom: H - 40 };
const COLUMN = (P.right - P.left) / DRUM_PADS.length;
const BAR = COLUMN * 0.46;
const PLOT_H = P.bottom - P.top;

const columnCentre = (index: number) => P.left + COLUMN * (index + 0.5);
const yOfGain = (db: number) =>
  P.bottom - ((clamp(db, GAIN_FLOOR_DB, GAIN_CEILING_DB) - GAIN_FLOOR_DB) / (GAIN_CEILING_DB - GAIN_FLOOR_DB)) * PLOT_H;
/** Pan is drawn inside the pad's own column so two pads never sit on top of each other. */
const xOfPan = (index: number, pan: number) => columnCentre(index) + (clamp(pan, -1, 1) * COLUMN) / 2.4;

const round2 = (value: number) => Math.round(value * 100) / 100;

/**
 * Velocity from where in a pad the pointer landed: the top is hardest.
 *
 * Hardware pads are velocity sensitive and a mouse is not, so the pad's own
 * height stands in for how hard it was hit. The pad shades from top to bottom
 * and reads the value out while hovering, so the mapping is visible rather than
 * something to be discovered.
 */
export function velocityFromPointer(offsetY: number, height: number): number {
  if (!(height > 0)) return KEY_VELOCITY;
  const top = 1 - clamp(offsetY / height, 0, 1);
  return Math.round(MIN_POINTER_VELOCITY + top * (127 - MIN_POINTER_VELOCITY));
}

/** Plays one pad. Auditions never touch the project, so failures are silent. */
async function triggerPad(instanceId: string, note: number, velocity: number): Promise<void> {
  try {
    await invoke("trigger_instrument_note", { instanceId, note, velocity });
  } catch {
    // An audition is a convenience: a closed engine must not raise an error here.
  }
}

export function DrumDevice({ ctl, instanceId, mediaSlots, canLoadFiles }: DeviceProps) {
  const { t } = useI18n();
  const [selected, setSelected] = useState(0);
  const [flashed, setFlashed] = useState<number | null>(null);
  const [hovered, setHovered] = useState<{ pad: number; velocity: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const flashTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => () => {
    if (flashTimer.current) clearTimeout(flashTimer.current);
  }, []);

  const pad = DRUM_PADS[selected];
  const value = (id: string) => ctl.value(id, DEFAULTS[id] ?? 0);
  const sampleOf = (index: number) => mediaSlots[index] ?? null;
  const selectedSample = sampleOf(selected);

  const hit = useCallback((index: number, velocity: number) => {
    setSelected(index);
    setFlashed(index);
    if (flashTimer.current) clearTimeout(flashTimer.current);
    flashTimer.current = setTimeout(() => setFlashed(null), FLASH_MS);
    void triggerPad(instanceId, DRUM_PADS[index].note, velocity);
  }, [instanceId]);

  const run = useCallback(async (action: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await action();
    } catch {
      // The commit either applied or it did not; the next state poll shows which.
    } finally {
      setBusy(false);
    }
  }, []);

  const loadSample = () => void run(async () => {
    const path = await invoke<string | null>("pick_audio_file");
    if (!path) return;
    await invoke("load_instrument_sample", { instanceId, slot: selected, path });
  });
  const clearSample = () => void run(() => invoke("clear_instrument_sample", { instanceId, slot: selected }));
  const loadFactoryKit = () => void run(() => invoke("load_factory_drum_kit", { instanceId }));

  const drag = useSvgDrag<{ index: number; gain: number; pan: number }>(ctl, {
    start: (point) => {
      const index = clamp(Math.floor((point.x - P.left) / COLUMN), 0, DRUM_PADS.length - 1);
      setSelected(index);
      const id = DRUM_PADS[index].id;
      return { index, gain: value(`${id}_gain_db`), pan: value(`${id}_pan`) };
    },
    move: (context, { dx, dy }): ParamValues => {
      const id = DRUM_PADS[context.index].id;
      return {
        [`${id}_gain_db`]: round2(clamp(context.gain - (dy / PLOT_H) * (GAIN_CEILING_DB - GAIN_FLOOR_DB), GAIN_FLOOR_DB, GAIN_CEILING_DB)),
        [`${id}_pan`]: round2(clamp(context.pan + (dx / COLUMN) * 2.4, -1, 1)),
      };
    },
  });

  const keys = useKeyGesture(ctl, (direction, fine): ParamValues => {
    if (direction === "left" || direction === "right") {
      return { [`${pad.id}_pan`]: round2(clamp(value(`${pad.id}_pan`) + (direction === "right" ? 1 : -1) * (fine ? 0.01 : 0.05), -1, 1)) };
    }
    return {
      [`${pad.id}_gain_db`]: round2(clamp(value(`${pad.id}_gain_db`) + (direction === "up" ? 1 : -1) * (fine ? 0.1 : 1), GAIN_FLOOR_DB, GAIN_CEILING_DB)),
    };
  });

  // A sampled pad's decay knob reads FULL at the top of its range, where the
  // sample plays whole; the same knob still reads in milliseconds below that.
  const formatDecay = (index: number, ms: number) =>
    sampleOf(index) && ms >= DRUM_DECAY_FULL_MS ? t("drums.decayFull") : formatMs(ms);

  return (
    <div className="device-layout device-drums">
      <div className="device-stage">
        <DeviceScreen
          label={t("device.drums.display")}
          hint={t("device.drums.hint")}
          footer={<span className="device-readout-chip">{t("drums.note", { note: pad.note })}</span>}
        >
          <svg preserveAspectRatio="none" viewBox={`0 0 ${W} ${H}`} className="device-svg" data-testid="drums-display" tabIndex={0} {...drag} {...keys}>
            <line x1={P.left} y1={P.bottom} x2={P.right} y2={P.bottom} className="device-axis" />
            {DRUM_PADS.map((item, index) => {
              const top = yOfGain(value(`${item.id}_gain_db`));
              const active = index === selected;
              const classes = ["device-drums-bar", active ? "active" : "", flashed === index ? "hit" : ""];
              return (
                <g key={item.id} data-pad={item.id} data-active={active ? "true" : "false"}>
                  <rect
                    x={columnCentre(index) - BAR / 2}
                    y={top}
                    width={BAR}
                    height={Math.max(1, P.bottom - top)}
                    rx={3}
                    className={classes.filter(Boolean).join(" ")}
                  />
                  <circle cx={xOfPan(index, value(`${item.id}_pan`))} cy={P.bottom + 10} r={4} className={active ? "device-drums-pan active" : "device-drums-pan"} />
                  <text x={columnCentre(index)} y={P.bottom + 28} className="device-drums-label">
                    {t(item.label)}
                  </text>
                </g>
              );
            })}
          </svg>
        </DeviceScreen>
      </div>

      <div className="drum-deck" aria-label={t("device.drums.padSelector")}>
        {DRUM_PADS.map((item, index) => {
          const classes = ["device-pad", index === selected ? "active" : "", flashed === index ? "hit" : ""];
          return (
            <section key={item.id} className={`drum-strip${index === selected ? " selected" : ""}`} style={{ "--pad-tone": PAD_TONES[index] } as CSSProperties} aria-label={t(item.label)}>
            <button
              type="button"
              data-pad-button={item.id}
              aria-pressed={index === selected}
              title={t("drums.padHint")}
              aria-label={t("drums.padAction", { pad: t(item.label), note: item.note })}
              className={classes.filter(Boolean).join(" ")}
              onPointerDown={(event) => {
                const rect = event.currentTarget.getBoundingClientRect();
                hit(index, velocityFromPointer(event.clientY - rect.top, rect.height));
              }}
              onPointerMove={(event) => {
                const rect = event.currentTarget.getBoundingClientRect();
                setHovered({ pad: index, velocity: velocityFromPointer(event.clientY - rect.top, rect.height) });
              }}
              onPointerLeave={() => setHovered((current) => (current?.pad === index ? null : current))}
              onKeyDown={(event) => {
                if (event.key !== "Enter" && event.key !== " ") return;
                event.preventDefault();
                hit(index, KEY_VELOCITY);
              }}
            >
              <span className="device-pad-name">{t(item.label)}</span>
              <span className="device-pad-meta">
                {hovered?.pad === index ? hovered.velocity : item.note}
              </span>
            </button>
            <DeviceKnob ctl={ctl} id={`${item.id}_tune`} label={t("device.tune")} format={formatSemitones} centerSnap step={0.1} />
            <DeviceKnob ctl={ctl} id={`${item.id}_decay_ms`} label={t("device.decay")} format={ms => formatDecay(index, ms)} logarithmic fallback={DEFAULTS[`${item.id}_decay_ms`]} />
            <DeviceKnob ctl={ctl} id={`${item.id}_tone`} label={t("device.tone")} format={formatUnit} step={0.01} fallback={DEFAULTS[`${item.id}_tone`]} />
            <DeviceKnob ctl={ctl} id={`${item.id}_pan`} label={t("device.pan")} format={formatPan} entry={PAN_ENTRY} centerSnap step={0.01} fallback={DEFAULTS[`${item.id}_pan`]} />
            <DrumFader ctl={ctl} id={`${item.id}_gain_db`} label={`${t(item.label)} · ${t("device.gain")}`} />
            </section>
          );
        })}
        <div className="drum-master"><DeviceKnob ctl={ctl} id="gain_db" label={t("device.output")} format={formatDb} fallback={DEFAULTS.gain_db} step={0.1} /></div>
      </div>

      <div className="device-sample-strip">
        <span className="device-sample-label">{t("drums.padSource", { pad: t(pad.label) })}</span>
        <span className="device-sample-name" data-testid="drums-sample-name">
          {selectedSample ? selectedSample.name : t("drums.synthesized")}
        </span>
        {canLoadFiles && (
          <button type="button" onClick={loadSample} disabled={busy}>{t("drums.loadSample")}</button>
        )}
        <button type="button" onClick={clearSample} disabled={busy || !selectedSample}>{t("drums.clearSample")}</button>
        <DeviceHeaderControls><button type="button" onClick={loadFactoryKit} disabled={busy}>{t("drums.factoryKit")}</button></DeviceHeaderControls>
      </div>

    </div>
  );
}

function DrumFader({ ctl, id, label }: { ctl: DeviceController; id: string; label: string }) {
  const spec = ctl.spec(id);
  const value = ctl.value(id, DEFAULTS[id] ?? 0);
  const dirty = useRef(false);
  const commit = (next: number) => {
    if (!dirty.current) return;
    dirty.current = false;
    void ctl.commit({ [id]: next });
  };
  return <div className="drum-fader" data-param={id}>
    <input type="range" aria-label={label} aria-orientation="vertical" aria-valuetext={formatDb(value)}
      min={spec?.minimum ?? GAIN_FLOOR_DB} max={spec?.maximum ?? GAIN_CEILING_DB} step={0.1} value={value} disabled={!spec}
      onChange={event => { dirty.current = true; ctl.preview({ [id]: event.currentTarget.valueAsNumber }); }}
      onPointerUp={event => commit(event.currentTarget.valueAsNumber)}
      onPointerCancel={() => { dirty.current = false; ctl.cancel([id]); }}
      onKeyUp={event => commit(event.currentTarget.valueAsNumber)}
      onBlur={event => commit(event.currentTarget.valueAsNumber)} />
    <span>{formatDb(value)}</span>
  </div>;
}

function formatSemitones(value: number): string {
  const rounded = Math.abs(value) < 0.05 ? 0 : value;
  return `${rounded > 0 ? "+" : ""}${rounded.toFixed(1)} st`;
}


const formatUnit = (value: number) => value.toFixed(2);

/** Controller shape the compact rack grid needs; the full device wants more. */
export type DrumPadGridController = Pick<DeviceController, "value">;
