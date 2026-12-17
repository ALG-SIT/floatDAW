import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { PAN_ENTRY, formatPan } from "../../panUnits";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../../i18n";
import type { MessageKey } from "../../locales/en";
import type { DeviceProps } from "./BuiltinDeviceHost";
import {
  DeviceKnob,
  DeviceScreen,
  DeviceSwitch,
  useKeyGesture,
  useSvgDrag,
} from "./DeviceControls";
import type { ParamValues } from "./useDeviceController";
import {
  clamp,
  formatDb,
  formatHz,
  formatMs,
  formatPercent,
  isBlackKey,
  noteName,
  samplerZoneForNote,
  type SamplerZoneMapping,
} from "./deviceMath";

/** Zones of `float_dsp::Sampler`, in media-slot order. */
export const SAMPLER_ZONE_COUNT = 8;

/** Parameter-id prefix of one zone, matching `float_dsp::SAMPLER_ZONE_IDS`. */
export const samplerZoneId = (zone: number) => `zone${zone + 1}`;

/** The layout only needs zone 1 to be reported to prove this is the sampler. */
export const SAMPLER_PARAMS = ["zone1_root_note", "zone1_low_note"] as const;

/** One colour per zone, used by the key map, the chips and the range bar alike. */
export const ZONE_COLORS = [
  "#e0794f", "#cf9a3c", "#96b04a", "#4fae86",
  "#4a9fb8", "#6f86cc", "#a473c4", "#c96a9a",
] as const;

/**
 * Bundled starter instruments, in the order `factory_instruments.rs` lists
 * them. The names are translated; the identifiers are what the command takes.
 */
export const FACTORY_INSTRUMENTS = [
  { id: "piano", label: "sampler.instrument.piano" },
  { id: "nylon_guitar", label: "sampler.instrument.nylonGuitar" },
  { id: "electric_guitar", label: "sampler.instrument.electricGuitar" },
  { id: "electric_bass", label: "sampler.instrument.electricBass" },
  { id: "harp", label: "sampler.instrument.harp" },
  { id: "clarinet", label: "sampler.instrument.clarinet" },
  { id: "xylophone", label: "sampler.instrument.xylophone" },
  { id: "drone", label: "sampler.instrument.drone" },
] as const satisfies readonly { id: string; label: MessageKey }[];

/** Documented defaults, used when the instance does not report a parameter. */
const DEFAULTS: Record<string, number> = {
  gain_db: -6,
  attack_ms: 1,
  decay_ms: 1000,
  sustain: 1,
  release_ms: 80,
  filter_cutoff_hz: 20000,
  filter_resonance: 0,
  velocity_sensitivity: 0.7,
};

const ZONE_DEFAULTS: Record<string, number> = {
  root_note: 60,
  low_note: 0,
  high_note: 127,
  tune: 0,
  gain_db: 0,
  pan: 0,
  loop: 0,
};

/** Velocity a keyboard-triggered key sends: a solid note, not a full-scale one. */
const KEY_VELOCITY = 100;
/** Softest velocity the top of a key can send; below this nothing is audible. */
const MIN_POINTER_VELOCITY = 24;

// ---------------------------------------------------------------------------
// Key map geometry: the 88 keys of a piano, A0 to C8.

const KEY_LOW = 21;
const KEY_HIGH = 108;
const W = 720;
const BAR_H = 34;
const KB_H = 104;
const BLACK_H = 64;
/** Height of the coloured band that marks which zone answers a key. */
const ZONE_BAND_H = 12;

interface KeyGeometry {
  note: number;
  black: boolean;
  x: number;
  width: number;
  centre: number;
}

const WHITE_COUNT = (() => {
  let count = 0;
  for (let note = KEY_LOW; note <= KEY_HIGH; note += 1) if (!isBlackKey(note)) count += 1;
  return count;
})();
const WHITE_W = W / WHITE_COUNT;
const BLACK_W = WHITE_W * 0.62;

/** Every drawn key, with the rectangle it occupies in viewBox units. */
export const KEYS: readonly KeyGeometry[] = (() => {
  const keys: KeyGeometry[] = [];
  let whites = 0;
  for (let note = KEY_LOW; note <= KEY_HIGH; note += 1) {
    if (isBlackKey(note)) {
      // A black key straddles the boundary after the white keys below it.
      const centre = whites * WHITE_W;
      keys.push({ note, black: true, x: centre - BLACK_W / 2, width: BLACK_W, centre });
    } else {
      const x = whites * WHITE_W;
      keys.push({ note, black: false, x, width: WHITE_W, centre: x + WHITE_W / 2 });
      whites += 1;
    }
  }
  return keys;
})();

const CENTRES = new Map(KEYS.map((key) => [key.note, key.centre]));

/** Horizontal centre of one key, clamped to the drawn range for notes outside it. */
export function keyCentre(note: number): number {
  const clamped = clamp(Math.round(note), KEY_LOW, KEY_HIGH);
  return CENTRES.get(clamped) ?? 0;
}

/** Key nearest a horizontal position, for dragging a zone's range or root. */
export function noteAtX(x: number): number {
  let best = KEYS[0];
  for (const key of KEYS) {
    if (Math.abs(key.centre - x) < Math.abs(best.centre - x)) best = key;
  }
  return best.note;
}

/**
 * Velocity from where in a key the pointer landed: pressing deeper is harder.
 *
 * A mouse has no velocity of its own, so the key's height stands in for how
 * hard it was played. The readout under the map names the value while hovering,
 * so the mapping is visible rather than something to be discovered.
 */
export function velocityFromKey(offsetY: number, height: number): number {
  if (!(height > 0)) return KEY_VELOCITY;
  return Math.round(MIN_POINTER_VELOCITY + clamp(offsetY / height, 0, 1) * (127 - MIN_POINTER_VELOCITY));
}

// ---------------------------------------------------------------------------

type Handle = "low" | "root" | "high";

export function SamplerDevice({ ctl, instanceId, mediaSlots, canLoadFiles }: DeviceProps) {
  const { t } = useI18n();
  const [selected, setSelected] = useState(0);
  const [assignRoot, setAssignRoot] = useState(false);
  const [hovered, setHovered] = useState<{ note: number; velocity: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const held = useRef<Set<number>>(new Set());

  const zoneParam = (zone: number, field: string) =>
    ctl.value(`${samplerZoneId(zone)}_${field}`, ZONE_DEFAULTS[field] ?? 0);
  const sampleOf = (zone: number) => mediaSlots[zone] ?? null;
  const selectedSample = sampleOf(selected);

  const zones: SamplerZoneMapping[] = useMemo(
    () =>
      Array.from({ length: SAMPLER_ZONE_COUNT }, (_, zone) => ({
        hasSample: Boolean(mediaSlots[zone]),
        rootNote: Math.round(zoneParam(zone, "root_note")),
        lowNote: Math.round(zoneParam(zone, "low_note")),
        highNote: Math.round(zoneParam(zone, "high_note")),
      })),
    // The controller's `value` closes over the current drafts, so a dragged
    // range redraws the key map while the gesture is still in progress.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [mediaSlots, ctl],
  );
  const loaded = zones.some((zone) => zone.hasSample);
  const owners = useMemo(() => KEYS.map((key) => samplerZoneForNote(zones, key.note)), [zones]);

  const release = useCallback(
    (note: number) => {
      if (!held.current.delete(note)) return;
      void invoke("trigger_instrument_note", { instanceId, note, velocity: 0 }).catch(() => undefined);
    },
    [instanceId],
  );
  const play = useCallback(
    (note: number, velocity: number) => {
      if (held.current.has(note)) return;
      held.current.add(note);
      // An audition is a convenience: a closed engine must not raise an error.
      void invoke("trigger_instrument_note", { instanceId, note, velocity }).catch(() => undefined);
    },
    [instanceId],
  );
  // A note left sounding when the editor closes would never be released.
  const releaseAll = useCallback(() => {
    for (const note of [...held.current]) release(note);
  }, [release]);
  useEffect(() => releaseAll, [releaseAll]);

  const playKey = (note: number, velocity: number) => {
    // Playing a key selects whichever zone answered it, so the controls below
    // always belong to the sound just heard.
    const owner = samplerZoneForNote(zones, note);
    if (owner !== null) setSelected(owner);
    play(note, velocity);
  };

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
  const loadFactoryInstrument = (instrumentId: string) => void run(async () => {
    await invoke("load_factory_instrument", { instanceId, instrumentId });
    // A starter instrument always lands in the first zone, so that is the one
    // whose controls should be in front of the person afterwards.
    setSelected(0);
  });

  // ---------------------------------------------------------------------------
  // Range bar: low key, root and high key of the selected zone.

  const low = Math.round(zoneParam(selected, "low_note"));
  const high = Math.round(zoneParam(selected, "high_note"));
  const root = Math.round(zoneParam(selected, "root_note"));
  const prefix = samplerZoneId(selected);
  const colour = ZONE_COLORS[selected % ZONE_COLORS.length];

  const rangeValues = (handle: Handle, note: number): ParamValues => {
    const target = clamp(note, 0, 127);
    // The handles cannot cross: dragging one past the other pushes it instead,
    // so a zone can never be left with an empty range.
    if (handle === "low") return { [`${prefix}_low_note`]: Math.min(target, high) };
    if (handle === "high") return { [`${prefix}_high_note`]: Math.max(target, low) };
    return { [`${prefix}_root_note`]: target };
  };

  const drag = useSvgDrag<Handle>(ctl, {
    start: (point) => {
      const distance = (note: number) => Math.abs(keyCentre(note) - point.x);
      let handle: Handle = "root";
      if (distance(low) < distance(root) && distance(low) <= distance(high)) handle = "low";
      else if (distance(high) < distance(root)) handle = "high";
      return handle;
    },
    move: (handle, { point }) => rangeValues(handle, noteAtX(point.x)),
  });

  // Arrow keys move a handle by a semitone, or by an octave without Shift, so
  // a range is reachable from the keyboard as well as from the pointer.
  const handleStep = (handle: Handle, current: number) =>
    (direction: "up" | "down" | "left" | "right", fine: boolean): ParamValues | null => {
      if (direction !== "left" && direction !== "right") return null;
      return rangeValues(handle, current + (direction === "right" ? 1 : -1) * (fine ? 1 : 12));
    };
  const lowKeys = useKeyGesture(ctl, handleStep("low", low));
  const rootKeys = useKeyGesture(ctl, handleStep("root", root));
  const highKeys = useKeyGesture(ctl, handleStep("high", high));

  const HANDLE_LABELS = {
    low: "sampler.handle.low",
    root: "sampler.handle.root",
    high: "sampler.handle.high",
  } as const;
  const handleLabel = (handle: Handle, note: number) =>
    t(HANDLE_LABELS[handle], { note: noteName(note) });

  const readout = hovered
    ? t("sampler.keyReadout", { note: noteName(hovered.note), velocity: hovered.velocity })
    : t("sampler.zoneReadout", {
        zone: selected + 1,
        root: noteName(root),
        low: noteName(low),
        high: noteName(high),
      });

  return (
    <div className="device-layout device-sampler">
      <div className="device-stage">
        <DeviceScreen
          label={t("device.sampler.map")}
          hint={t("device.sampler.mapHint")}
          footer={<span className="device-readout-chip">{readout}</span>}
        >
          <svg preserveAspectRatio="none" viewBox={`0 0 ${W} ${BAR_H}`} className="device-svg sampler-range" data-testid="sampler-range" {...drag}>
            {zones.map((zone, index) =>
              zone.hasSample && index !== selected ? (
                <line
                  key={index}
                  x1={keyCentre(zone.lowNote)}
                  x2={keyCentre(zone.highNote)}
                  y1={BAR_H - 6}
                  y2={BAR_H - 6}
                  className="sampler-range-other"
                  stroke={ZONE_COLORS[index % ZONE_COLORS.length]}
                />
              ) : null,
            )}
            <line
              x1={low < KEY_LOW ? 0 : keyCentre(low)}
              x2={high > KEY_HIGH ? W : keyCentre(high)}
              y1={16}
              y2={16}
              className="sampler-range-bar"
              stroke={colour}
            />
            {(
              [
                { id: "low" as Handle, note: low, keys: lowKeys, shape: "circle" },
                { id: "high" as Handle, note: high, keys: highKeys, shape: "circle" },
                { id: "root" as Handle, note: root, keys: rootKeys, shape: "diamond" },
              ]
            ).map((handle) => (
              <g
                key={handle.id}
                role="slider"
                tabIndex={0}
                className="device-handle"
                data-handle={handle.id}
                aria-label={handleLabel(handle.id, handle.note)}
                aria-valuetext={noteName(handle.note)}
                {...handle.keys}
              >
                {handle.shape === "diamond" ? (
                  <rect
                    x={keyCentre(handle.note) - 6}
                    y={10}
                    width={12}
                    height={12}
                    transform={`rotate(45 ${keyCentre(handle.note)} 16)`}
                    className="device-handle-dot"
                  />
                ) : (
                  <circle cx={keyCentre(handle.note)} cy={16} r={7} className="device-handle-dot" />
                )}
              </g>
            ))}
          </svg>

          <svg
            preserveAspectRatio="none" viewBox={`0 0 ${W} ${KB_H}`}
            className="device-svg sampler-keys"
            data-testid="sampler-keyboard"
            onPointerLeave={() => {
              setHovered(null);
              releaseAll();
            }}
          >
            {KEYS.map((key, index) => {
              const owner = owners[index];
              const height = key.black ? BLACK_H : KB_H;
              return (
                <g key={key.note} className={key.black ? "sampler-key black" : "sampler-key white"}>
                  <rect x={key.x} y={0} width={key.width} height={height} rx={2} className="sampler-key-face" />
                  {owner !== null && (
                    // A band along the foot of the key rather than a wash over
                    // it: coverage has to be legible without the keyboard
                    // ceasing to look like one.
                    <rect
                      x={key.x}
                      y={height - ZONE_BAND_H}
                      width={key.width}
                      height={ZONE_BAND_H}
                      className="sampler-key-zone"
                      fill={ZONE_COLORS[owner % ZONE_COLORS.length]}
                      opacity={owner === selected ? 1 : 0.45}
                    />
                  )}
                  {owner !== null && zones[owner].rootNote === key.note && (
                    <circle cx={key.centre} cy={height - ZONE_BAND_H - 7} r={4} className="sampler-key-root" fill={ZONE_COLORS[owner % ZONE_COLORS.length]} />
                  )}
                  <rect
                    x={key.x}
                    y={0}
                    width={key.width}
                    height={height}
                    className="sampler-key-hit"
                    data-key={key.note}
                    onPointerDown={(event) => {
                      const rect = event.currentTarget.getBoundingClientRect();
                      if (event.button !== 0) return;
                      if (assignRoot) {
                        void ctl.commit(rangeValues("root", key.note));
                        setAssignRoot(false);
                        return;
                      }
                      event.currentTarget.setPointerCapture?.(event.pointerId);
                      playKey(key.note, velocityFromKey(event.clientY - rect.top, rect.height));
                    }}
                    onPointerMove={(event) => {
                      const rect = event.currentTarget.getBoundingClientRect();
                      setHovered({ note: key.note, velocity: velocityFromKey(event.clientY - rect.top, rect.height) });
                    }}
                    onPointerUp={() => release(key.note)}
                    onPointerCancel={() => release(key.note)}
                    onLostPointerCapture={() => release(key.note)}
                  />
                </g>
              );
            })}
          </svg>
          {!loaded && <p className="sampler-empty">{t("sampler.emptyInstrument")}</p>}
        </DeviceScreen>
      </div>

      <div className="sampler-deck"><div className="sampler-deck-content">
      <div className={`sampler-factory ${loaded ? "" : "inviting"}`}>
        <span className="device-sample-label">{t("sampler.factory")}</span>
        {FACTORY_INSTRUMENTS.map((instrument) => (
          <button
            key={instrument.id}
            type="button"
            data-factory={instrument.id}
            disabled={busy}
            title={t("sampler.factoryHint")}
            onClick={() => loadFactoryInstrument(instrument.id)}
          >
            {t(instrument.label)}
          </button>
        ))}
        <small className="sampler-factory-hint">{t("sampler.factoryHint")}</small>
      </div>

      <div className="device-pad-row sampler-zones" aria-label={t("device.sampler.zoneSelector")}>
        {Array.from({ length: SAMPLER_ZONE_COUNT }, (_, zone) => {
          const sample = sampleOf(zone);
          return (
            <button
              key={zone}
              type="button"
              data-zone={samplerZoneId(zone)}
              aria-pressed={zone === selected}
              className={`device-pad sampler-zone ${zone === selected ? "active" : ""}`}
              style={{ ["--zone-color" as string]: ZONE_COLORS[zone % ZONE_COLORS.length] }}
              onClick={() => setSelected(zone)}
            >
              <span className="device-pad-name">{t("sampler.zone", { zone: zone + 1 })}</span>
              <span className="device-pad-meta">
                {sample ? sample.name : t("sampler.zoneEmpty")}
              </span>
            </button>
          );
        })}
      </div>

      <p className="device-pad-hint">{t("sampler.hint")}</p>

      <div className="device-sample-strip">
        <span className="device-sample-label">{t("sampler.zoneSource", { zone: selected + 1 })}</span>
        <span className="device-sample-name" data-testid="sampler-sample-name">
          {selectedSample ? selectedSample.name : t("sampler.zoneEmpty")}
        </span>
        <button
          type="button"
          className="sampler-root-mode"
          aria-pressed={assignRoot}
          onClick={() => setAssignRoot(!assignRoot)}
        >
          {t("sampler.root")} · {noteName(root)}
        </button>
        <button type="button" disabled={!selectedSample} onPointerDown={() => playKey(root, KEY_VELOCITY)} onPointerUp={() => release(root)} onPointerLeave={() => release(root)}>
          {t("sampler.audition")}
        </button>
        {canLoadFiles && (
          <button type="button" onClick={loadSample} disabled={busy}>{t("sampler.loadSample")}</button>
        )}
        <button type="button" onClick={clearSample} disabled={busy || !selectedSample}>{t("sampler.clearSample")}</button>
      </div>

      <div className="device-controls-row">
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id={`${prefix}_root_note`} label={t("sampler.root")} format={noteName} step={1} fallback={ZONE_DEFAULTS.root_note} />
          <DeviceKnob ctl={ctl} id={`${prefix}_tune`} label={t("device.tune")} format={formatSemitones} centerSnap step={0.1} />
          <DeviceKnob ctl={ctl} id={`${prefix}_gain_db`} label={t("device.gain")} format={(v) => formatDb(v)} step={0.1} />
          <DeviceKnob ctl={ctl} id={`${prefix}_pan`} label={t("device.pan")} format={formatPan} entry={PAN_ENTRY} centerSnap step={0.01} />
          <DeviceSwitch ctl={ctl} id={`${prefix}_loop`} label={t("sampler.loop")} />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="attack_ms" label={t("device.attack")} format={formatMs} logarithmic fallback={DEFAULTS.attack_ms} size="small" />
          <DeviceKnob ctl={ctl} id="decay_ms" label={t("device.decay")} format={formatMs} logarithmic fallback={DEFAULTS.decay_ms} size="small" />
          <DeviceKnob ctl={ctl} id="sustain" label={t("device.sustain")} format={formatPercent} step={0.01} fallback={DEFAULTS.sustain} size="small" />
          <DeviceKnob ctl={ctl} id="release_ms" label={t("device.release")} format={formatMs} logarithmic fallback={DEFAULTS.release_ms} size="small" />
        </div>
        <div className="device-knob-group">
          <DeviceKnob ctl={ctl} id="filter_cutoff_hz" label={t("device.cutoff")} format={formatHz} logarithmic step={1} fallback={DEFAULTS.filter_cutoff_hz} size="small" />
          <DeviceKnob ctl={ctl} id="filter_resonance" label={t("device.resonance")} format={formatPercent} step={0.01} fallback={DEFAULTS.filter_resonance} size="small" />
          <DeviceKnob ctl={ctl} id="velocity_sensitivity" label={t("device.velocity")} format={formatPercent} step={0.01} fallback={DEFAULTS.velocity_sensitivity} size="small" />
          <DeviceKnob ctl={ctl} id="gain_db" label={t("device.output")} format={(v) => formatDb(v)} size="large" step={0.1} fallback={DEFAULTS.gain_db} />
        </div>
      </div>
      </div></div>
    </div>
  );
}

function formatSemitones(value: number): string {
  const rounded = Math.abs(value) < 0.05 ? 0 : value;
  return `${rounded > 0 ? "+" : ""}${rounded.toFixed(1)} st`;
}
