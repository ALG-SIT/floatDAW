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
import { Icon } from "../Icon";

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
// The rail always maps the entire MIDI domain; only the playable keys page.
const W = 720;
const BAR_H = 34;
const KB_H = 108;
const BLACK_H = 67;
const ZONE_BAND_H = 2;
const KEY_COUNT = 48;
const LAST_START = 128 - KEY_COUNT;
const MIDI_NOTES = Array.from({ length: 128 }, (_, i) => i);
const keyCentre = (note: number) => 8 + note * (W - 16) / 127;
const noteAtX = (x: number) => Math.round((x - 8) * 127 / (W - 16));
const startForRoot = (root: number) => clamp(Math.floor(root / 12) * 12 - 12, 0, LAST_START);

function keyboard(start: number) {
  // The final page starts on G♯. Leave room for its full hit target.
  const inset = isBlackKey(start) ? 0.31 : 0;
  const whiteWidth = W / (28 + inset);
  let whites = inset;
  return MIDI_NOTES.slice(start, start + KEY_COUNT).map(note => {
    const black = isBlackKey(note);
    const width = whiteWidth * (black ? 0.62 : 1);
    const centre = (whites + (black ? 0 : 0.5)) * whiteWidth;
    if (!black) whites++;
    return { note, black, width, centre, x: centre - width / 2 };
  }).sort((a, b) => Number(a.black) - Number(b.black));
}

/**
 * Velocity from where in a key the pointer landed: pressing deeper is harder.
 *
 * A mouse has no velocity of its own, so the key's height stands in for how
 * hard it was played. The readout above the map names the value while hovering,
 * so the mapping is visible rather than something to be discovered.
 */
export function velocityFromKey(offsetY: number, height: number): number {
  if (!(height > 0)) return KEY_VELOCITY;
  return Math.round(MIN_POINTER_VELOCITY + clamp(offsetY / height, 0, 1) * (127 - MIN_POINTER_VELOCITY));
}

// ---------------------------------------------------------------------------

type Handle = "low" | "root" | "high";

export function SamplerDevice({ ctl, instanceId, mediaSlots, canLoadFiles }: DeviceProps) {
  const { t, th, isAdvanced } = useI18n();
  const [selected, setSelected] = useState(0);
  const [assignRoot, setAssignRoot] = useState(false);
  const [expanded, setExpanded] = useState(false);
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
  const [start, setStart] = useState(() => startForRoot(zones[0].rootNote));
  const keys = useMemo(() => keyboard(start), [start]);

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

  const showRange = (first: number) => {
    releaseAll();
    setHovered(null);
    setStart(first);
  };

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
    setAssignRoot(false);
  });

  // ---------------------------------------------------------------------------
  // Range bar: low key, root and high key of the selected zone.

  const low = Math.round(zoneParam(selected, "low_note"));
  const high = Math.round(zoneParam(selected, "high_note"));
  const root = Math.round(zoneParam(selected, "root_note"));
  // Follow root edits and preset changes, but leave manual paging and audition alone.
  const previousZone = useRef({ selected, root });
  useEffect(() => {
    const before = previousZone.current;
    previousZone.current = { selected, root };
    if (before.selected !== selected || before.root === root || (root >= start && root < start + KEY_COUNT)) return;
    releaseAll();
    setHovered(null);
    setStart(startForRoot(root));
  }, [selected, root, start, releaseAll]);
  const prefix = samplerZoneId(selected);
  const colour = ZONE_COLORS[selected % ZONE_COLORS.length];

  const rangeValues = (handle: Handle, note: number): ParamValues => {
    const target = clamp(note, 0, 127);
    // Stop each range handle at its opposite so the zone never becomes empty.
    if (handle === "low") return { [`${prefix}_low_note`]: Math.min(target, high) };
    if (handle === "high") return { [`${prefix}_high_note`]: Math.max(target, low) };
    return { [`${prefix}_root_note`]: target };
  };

  const drag = useSvgDrag<Handle>(ctl, {
    start: (point) => {
      const distance = (note: number) => Math.abs(keyCentre(note) - point.x);
      let handle: Handle = "root";
      // The rail moves the root except on the two range end handles.
      if (distance(low) <= 10 && distance(low) < distance(root) && distance(low) <= distance(high)) handle = "low";
      else if (distance(high) <= 10 && distance(high) < distance(root)) handle = "high";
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
        <DeviceScreen label={t("device.sampler.map")}>
          <div className="sampler-toolbar">
            <span title={readout}>
              {hovered ? readout : <>{t("sampler.zone", { zone: selected + 1 })}　<b>{t("sampler.root")} {noteName(root)}</b></>}
            </span>
            <button type="button" className="sampler-root-mode" aria-pressed={assignRoot}
              disabled={!ctl.spec(`${prefix}_root_note`)} onClick={() => setAssignRoot(!assignRoot)}>
              {t(assignRoot ? "sampler.chooseKey" : "sampler.setRoot")}
            </button>
            <button type="button" className="sampler-octave" aria-label={t("sampler.down")} disabled={!start}
              onClick={() => showRange(Math.floor((start - 1) / 12) * 12)}><Icon name="chevronLeft" size={14} /></button>
            {noteName(start)} – {noteName(start + KEY_COUNT - 1)}
            <button type="button" className="sampler-octave" aria-label={t("sampler.up")} disabled={start === LAST_START}
              onClick={() => showRange(Math.min(start + 12, LAST_START))}><Icon name="chevronRight" size={14} /></button>
          </div>
          <svg preserveAspectRatio="none" viewBox={`0 0 ${W} ${BAR_H}`} className="device-svg sampler-range" data-testid="sampler-range" {...drag}>
            <title>{th("device.sampler.mapHint")} {readout}</title>
            <rect y={5} width={W} height={22} fill="#53555a" />
            {zones.map((zone, index) => zone.hasSample && index !== selected && (
              <g key={index} opacity={0.55}>
                <line x1={keyCentre(zone.lowNote)} x2={keyCentre(zone.highNote)} y1={25} y2={25}
                  stroke={ZONE_COLORS[index]} />
                <rect x={keyCentre(zone.rootNote) - 4} y={6} width={8} height={20} fill={ZONE_COLORS[index]} />
              </g>
            ))}
            <line
              x1={keyCentre(low)}
              x2={keyCentre(high)}
              y1={16}
              y2={16}
              className="sampler-range-bar"
              stroke={colour}
            />
            {(
              [
                { id: "low" as Handle, note: low, keys: lowKeys, shape: "circle" },
                { id: "high" as Handle, note: high, keys: highKeys, shape: "circle" },
                { id: "root" as Handle, note: root, keys: rootKeys, shape: "marker" },
              ]
            ).map((handle) => (
              <g
                key={handle.id}
                role="slider"
                tabIndex={0}
                className="device-handle"
                data-handle={handle.id}
                aria-label={handleLabel(handle.id, handle.note)}
                aria-valuemin={0}
                aria-valuemax={127}
                aria-valuenow={handle.note}
                aria-valuetext={noteName(handle.note)}
                {...handle.keys}
              >
                {handle.shape === "marker" ? (
                  <rect x={keyCentre(handle.note) - 4} y={6} width={8} height={20}
                    className="device-handle-dot" style={{ fill: colour }} />
                ) : (
                  <circle cx={keyCentre(handle.note)} cy={16} r={5} className="device-handle-dot" />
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
            <title>{th("sampler.hint")}</title>
            {keys.map((key) => {
              const owner = samplerZoneForNote(zones, key.note);
              const height = key.black ? BLACK_H : KB_H;
              return (
                <g key={key.note} className={key.black ? "sampler-key black" : "sampler-key white"}>
                  <rect x={key.x} y={0} width={key.width} height={height} rx={2} className="sampler-key-face"
                    style={root === key.note ? { fill: colour } : undefined} />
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
                  {(key.note % 12 === 0 || root === key.note) && (
                    <text x={key.centre} y={height - 11} textAnchor="middle" fontSize={8}
                      fill={root === key.note ? "white" : "#444"}>{noteName(key.note)}</text>
                  )}
                  <rect
                    x={key.x}
                    y={0}
                    width={key.width}
                    height={height}
                    className="sampler-key-hit"
                    data-key={key.note}
                    aria-label={noteName(key.note)}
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
        </DeviceScreen>
      </div>

      <div className="sampler-deck"><div className="sampler-deck-content">
      <div className={`sampler-factory ${loaded ? "" : "inviting"}`}>
        {!loaded && !isAdvanced && <span className="sampler-empty">{th("sampler.emptyInstrument")}</span>}
        <span className="device-sample-label">{t("sampler.factory")}</span>
        {FACTORY_INSTRUMENTS.map((instrument) => (
          <button
            key={instrument.id}
            type="button"
            data-factory={instrument.id}
            disabled={busy}
            title={th("sampler.factoryHint")}
            onClick={() => loadFactoryInstrument(instrument.id)}
          >
            {t(instrument.label)}
          </button>
        ))}
        {!isAdvanced && <small className="sampler-factory-hint">{th("sampler.factoryHint")}</small>}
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
              title={sample?.name}
              onClick={() => {
                setSelected(zone);
                showRange(startForRoot(zones[zone].rootNote));
              }}
            >
              <span className="device-pad-name">{t("sampler.zone", { zone: zone + 1 })}</span>
              <span className="device-pad-meta">
                {sample ? sample.name : t("sampler.zoneEmpty")}
              </span>
            </button>
          );
        })}
      </div>

      <div className="device-sample-strip">
        <span className="device-sample-label">{t("sampler.zoneSource", { zone: selected + 1 })}</span>
        <span className="device-sample-name" data-testid="sampler-sample-name">
          {selectedSample ? selectedSample.name : t("sampler.zoneEmpty")}
        </span>
        <label>{t("sampler.root")} <select value={root} disabled={!ctl.spec(`${prefix}_root_note`)}
          onChange={event => {
            const note = Number(event.target.value);
            setAssignRoot(false);
            void ctl.commit(rangeValues("root", note));
          }}>
          {MIDI_NOTES.map(note => <option key={note} value={note}>{noteName(note)}</option>)}
        </select></label>
        <button type="button" disabled={!selectedSample} onPointerDown={() => playKey(root, KEY_VELOCITY)} onPointerUp={() => release(root)} onPointerLeave={() => release(root)}>
          {t("sampler.audition")}
        </button>
        {canLoadFiles && (
          <button type="button" onClick={loadSample} disabled={busy}>{t("sampler.loadSample")}</button>
        )}
        <button type="button" onClick={clearSample} disabled={busy || !selectedSample}>{t("sampler.clearSample")}</button>
      </div>

      <div className="device-controls-row sampler-main">
        <DeviceKnob ctl={ctl} id={`${prefix}_tune`} label={t("device.tune")} format={formatSemitones} centerSnap step={0.1} />
        <DeviceKnob ctl={ctl} id={`${prefix}_gain_db`} label={t("device.gain")} format={(v) => formatDb(v)} step={0.1} />
        <DeviceKnob ctl={ctl} id={`${prefix}_pan`} label={t("device.pan")} format={formatPan} entry={PAN_ENTRY} centerSnap step={0.01} />
        <DeviceKnob ctl={ctl} id="attack_ms" label={t("device.attack")} format={formatMs} logarithmic fallback={DEFAULTS.attack_ms} />
        <DeviceKnob ctl={ctl} id="decay_ms" label={t("device.decay")} format={formatMs} logarithmic fallback={DEFAULTS.decay_ms} />
        <DeviceKnob ctl={ctl} id="sustain" label={t("device.sustain")} format={formatPercent} step={0.01} fallback={DEFAULTS.sustain} />
        <DeviceKnob ctl={ctl} id="release_ms" label={t("device.release")} format={formatMs} logarithmic fallback={DEFAULTS.release_ms} />
        <DeviceKnob ctl={ctl} id="gain_db" label={t("device.output")} format={(v) => formatDb(v)} step={0.1} fallback={DEFAULTS.gain_db} />
      </div>
      <div className="sampler-more">
        <button type="button" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
          {t("sampler.loop")} · {t("device.cutoff")} · {t("device.resonance")} · {t("device.velocity")}
        </button>
        {expanded && <div className="device-controls-row">
          <DeviceSwitch ctl={ctl} id={`${prefix}_loop`} label={t("sampler.loop")} />
          <DeviceKnob ctl={ctl} id="filter_cutoff_hz" label={t("device.cutoff")} format={formatHz} logarithmic step={1} fallback={DEFAULTS.filter_cutoff_hz} size="small" />
          <DeviceKnob ctl={ctl} id="filter_resonance" label={t("device.resonance")} format={formatPercent} step={0.01} fallback={DEFAULTS.filter_resonance} size="small" />
          <DeviceKnob ctl={ctl} id="velocity_sensitivity" label={t("device.velocity")} format={formatPercent} step={0.01} fallback={DEFAULTS.velocity_sensitivity} size="small" />
        </div>}
      </div>
      </div></div>
    </div>
  );
}

function formatSemitones(value: number): string {
  const rounded = Math.abs(value) < 0.05 ? 0 : value;
  return `${rounded > 0 ? "+" : ""}${rounded.toFixed(1)} st`;
}
