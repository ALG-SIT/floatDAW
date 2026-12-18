import { DeviceHeaderControls } from "./DeviceFrame";
import { useCallback, useEffect, useRef, useState, type ReactNode, type CSSProperties } from "react";
import { PAN_ENTRY, formatPan } from "../../panUnits";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../../i18n";
import type { MessageKey } from "../../locales/en";
import type { DeviceProps } from "./BuiltinDeviceHost";
import { DeviceKnob } from "./DeviceControls";
import type { DeviceController } from "./useDeviceController";
import { clamp, formatDb, formatMs } from "./deviceMath";
import { drumPattern } from "./drumPattern";
import "./drum-v5.css";
import { Icon } from "../Icon";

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

export function DrumDevice({ ctl, instanceId, mediaSlots, canLoadFiles, drumTrack, sampleRate, meters }: DeviceProps) {
  const { t, th } = useI18n();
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

  // A sampled pad's decay knob reads FULL at the top of its range, where the
  // sample plays whole; the same knob still reads in milliseconds below that.
  const formatDecay = (index: number, ms: number) =>
    sampleOf(index) && ms >= DRUM_DECAY_FULL_MS ? t("drums.decayFull") : formatMs(ms);

  const anySolo = DRUM_PADS.some(item => value(`${item.id}_solo`) >= 0.5);
  const pattern = drumTrack ? drumPattern(drumTrack, sampleRate, meters.positionSample ?? 0, DRUM_KEYS) : null;
  const [openFailed, setOpenFailed] = useState(false);
  function openClip(clipId: string) {
    setOpenFailed(false);
    void invoke("focus_drum_midi_clip", { instanceId, clipId }).catch(() => setOpenFailed(true));
  }
  return (
    <div className="device-layout device-drums">
      <div className="drum-deck" aria-label={t("device.drums.padSelector")}>
        {DRUM_PADS.map((item, index) => {
          const classes = ["device-pad", index === selected ? "active" : "", flashed === index ? "hit" : ""];
          const muted = value(`${item.id}_mute`) >= 0.5;
          const solo = value(`${item.id}_solo`) >= 0.5;
          return (
            <section data-silent={muted || (anySolo && !solo)} key={item.id} className={`drum-strip${index === selected ? " selected" : ""}`} style={{ "--pad-tone": PAD_TONES[index] } as CSSProperties} aria-label={t(item.label)}>
            <button
              type="button"
              data-pad-button={item.id}
              aria-pressed={index === selected}
              title={th("drums.padHint")}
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
            <div className="drum-knobs">
            <DeviceKnob ctl={ctl} id={`${item.id}_tune`} label={t("device.tune")} format={formatSemitones} centerSnap step={0.1} />
            <DeviceKnob ctl={ctl} id={`${item.id}_decay_ms`} label={t("device.decay")} format={ms => formatDecay(index, ms)} logarithmic fallback={DEFAULTS[`${item.id}_decay_ms`]} />
            <DeviceKnob ctl={ctl} id={`${item.id}_tone`} label={t("device.tone")} format={formatUnit} step={0.01} fallback={DEFAULTS[`${item.id}_tone`]} />
            <DeviceKnob ctl={ctl} id={`${item.id}_pan`} label={t("device.pan")} format={formatPan} entry={PAN_ENTRY} centerSnap step={0.01} fallback={DEFAULTS[`${item.id}_pan`]} />
            </div>
            <DrumFader ctl={ctl} id={`${item.id}_gain_db`} label={`${t(item.label)} · ${t("device.gain")}`}>
              <DrumMeter level={meters.drum?.levels[index]} hold={meters.drum?.holds[index]} />
            </DrumFader>
            <div className="drum-switches">
              {(["mute", "solo"] as const).map(kind => {
                const id = `${item.id}_${kind}`;
                const on = kind === "mute" ? muted : solo;
                const label = t(kind === "mute" ? "drumV5.mute" : "drumV5.solo", { pad: t(item.label) });
                return <button key={kind} type="button" aria-pressed={on} aria-label={label} title={label}
                  disabled={!ctl.spec(id)} onClick={() => void ctl.commit({ [id]: on ? 0 : 1 })}>{kind === "mute" ? "M" : "S"}</button>;
              })}
            </div>
            </section>
          );
        })}
        <section className="drum-strip drum-master" aria-label={t("device.output")}>
          <span className="drum-master-title">{t("device.output")}</span>
          <DrumFader ctl={ctl} id="gain_db" label={t("device.output")}>
            <div className="drum-stereo-meters" aria-hidden="true">
              {[8, 9].map(index => <DrumMeter key={index} level={meters.drum?.levels[index]} hold={meters.drum?.holds[index]} />)}
            </div>
          </DrumFader>
        </section>
      </div>

      {pattern && <section className="drum-pattern">
        <div className="drum-pattern-head">
          <span>{t("drumV5.pattern")} · {pattern.section && `${pattern.section} · `}{t("drumV5.bars", { first: pattern.bar, last: pattern.bar + 1 })}</span>
          <button type="button" onClick={() => openClip(pattern.clipId)}>{t("drumV5.openClip")} <Icon name="chevronRight" size={12} /></button>
        </div>
        {openFailed && <span role="alert">{t("drumV5.openFailed")}</span>}
        {pattern.rows.map(row => <div className="drum-pattern-row" key={row.pad} style={{ "--pad-tone": PAD_TONES[row.pad] } as CSSProperties}>
          <span>{t(DRUM_PADS[row.pad].label)}</span>
          <div className="drum-pattern-grid" aria-hidden="true" style={{ gridTemplateColumns: `repeat(${pattern.columns}, minmax(0, 1fr))` }}>
            {Array.from({ length: pattern.columns }, (_, i) => <i key={i} data-hit={row.hits.includes(i)} data-playhead={i === pattern.playStep} />)}
          </div>
        </div>)}
      </section>}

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

function DrumFader({ ctl, id, label, children }: { ctl: DeviceController; id: string; label: string; children: ReactNode }) {
  const spec = ctl.spec(id);
  const value = ctl.value(id, DEFAULTS[id] ?? 0);
  const dirty = useRef(false);
  const commit = (next: number) => {
    if (!dirty.current) return;
    dirty.current = false;
    void ctl.commit({ [id]: next });
  };
  return <div className="drum-fader" data-param={id}>
    <div className="drum-fader-lane"><input type="range" aria-label={label} aria-orientation="vertical" aria-valuetext={formatDb(value)}
      min={spec?.minimum ?? GAIN_FLOOR_DB} max={spec?.maximum ?? GAIN_CEILING_DB} step={0.1} value={value} disabled={!spec}
      onChange={event => { dirty.current = true; ctl.preview({ [id]: event.currentTarget.valueAsNumber }); }}
      onPointerUp={event => commit(event.currentTarget.valueAsNumber)}
      onPointerCancel={() => { dirty.current = false; ctl.cancel([id]); }}
      onKeyUp={event => commit(event.currentTarget.valueAsNumber)}
      onBlur={event => commit(event.currentTarget.valueAsNumber)} />{children}</div>
    <span>{formatDb(value)}</span>
  </div>;
}

const DRUM_KEYS = DRUM_PADS.map(pad => pad.note);

function DrumMeter({ level, hold }: { level?: number; hold?: number }) {
  const percent = (db: number) => clamp((db + 60) / 60, 0, 1) * 100;
  return <div className="drum-level-meter" aria-hidden="true" title={level != null && level > -60 ? formatDb(level) : undefined}>
    {level != null && <i style={{ height: `${percent(level)}%` }} />}
    {hold != null && hold > -60 && <b style={{ bottom: `${Math.min(98, percent(hold))}%` }} />}
  </div>;
}

function formatSemitones(value: number): string {
  const rounded = Math.abs(value) < 0.05 ? 0 : value;
  return `${rounded > 0 ? "+" : ""}${rounded.toFixed(1)} st`;
}


const formatUnit = (value: number) => value.toFixed(2);

/** Controller shape the compact rack grid needs; the full device wants more. */
export type DrumPadGridController = Pick<DeviceController, "value">;
