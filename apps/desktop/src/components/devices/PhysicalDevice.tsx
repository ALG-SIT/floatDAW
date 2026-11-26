import { DeviceHeaderControls } from "./DeviceFrame";
import type { CSSProperties } from "react";
import { useI18n } from "../../i18n";
import { physicalEn } from "../../locales/en";
import type { PluginEditorParameter } from "../../types";
import type { DeviceProps } from "./BuiltinDeviceHost";
import type { DeviceController } from "./useDeviceController";
import { DeviceKnob, DeviceSegmented, DeviceSwitch } from "./DeviceControls";
import "./physical.css";

const FAMILIES = {
  piano: { accent: "#d3b68b", groups: ["hammer_hardness dynamics mechanical_noise", "brightness detune sympathetic release", "soundboard_size"] },
  epiano: { accent: "#9bbfc8", groups: ["hammer_hardness dynamics", "tonebar decay release", "pickup_symmetry pickup_distance drive", "tremolo_rate tremolo_depth"] },
  pluck: { accent: "#c9a278", groups: ["palm_mute"] },
  strings: { accent: "#c69b8b", groups: ["bow_pressure bow_speed bow_position", "body_size body_amount release", "ensemble", "vibrato vibrato_rate vibrato_delay", "attack mono_legato"] },
  winds: { accent: "#9cb99a", groups: ["breath embouchure breath_noise growl", "brightness", "", "vibrato vibrato_rate", "attack release glide"] },
  brass: { accent: "#d6bc72", groups: ["mouth_pressure lip_tension breath_noise", "bell_size mute", "", "vibrato", "attack release glide"] },
  mallets: { accent: "#b6a7d2", groups: ["hardness strike_position dynamics", "decay resonator release", "", "motor_rate motor_depth"] },
} as const;
type Family = keyof typeof FAMILIES;
const SECTIONS = ["exciter", "resonator", "body", "expression", "envelope", "other"] as const;

const timeInMs = (p: PluginEditorParameter) => p.unit === "s" && p.maximum <= 1;

/** Numeric entry uses the same fixed unit as the readout throughout the parameter range. */
export function physicalParameterEntry(parameter: PluginEditorParameter) {
  const scale = timeInMs(parameter) ? 1000 : 1;
  return {
    toEntry: (value: number) => String(Number((value * scale).toFixed(4))),
    fromEntry: (raw: string): number | null => {
      if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(raw.trim())) return null;
      const value = Number(raw) / scale;
      if (!Number.isFinite(value)) return null;
      return parameter.unit === "voices" ? Math.round(value) : value;
    },
  };
}

/** Display units follow the DSP metadata; unitless ratios are not invented percentages. */
export function formatPhysicalParameter(value: number, parameter: PluginEditorParameter): string {
  if (parameter.unit === "voices") return String(Math.round(value));
  if (timeInMs(parameter)) return `${Number((value * 1000).toFixed(1))} ms`;
  const number = Number(value.toFixed(parameter.unit === "cent" ? 1 : 2)).toString();
  return parameter.unit ? `${number} ${parameter.unit}` : number;
}

/** Schematic of the physical control state, deliberately not a simulated audio meter. */
function InstrumentVisual({ family, ctl, model }: { family: Family; ctl: DeviceController; model: number }) {
  const v = (id: string, fallback = 0.5) => ctl.value(id, fallback);
  const hardness = v(family === "mallets" ? "hardness" : "hammer_hardness");
  const position = 50 + v(family === "strings" ? "bow_position" : "strike_position", 0.38) * 220;
  return <svg className="physical-illustration" viewBox="0 0 360 150" aria-hidden="true" data-model={model}>
    <path className="physical-guide" d="M20 125H340 M20 25H340 M40 15V135 M320 15V135" />
    {family === "piano" && <g>
      <path className="physical-body" d={model === 1 ? "M45 35H310V115H45Z" : "M45 110V40Q115 5 230 28Q310 36 310 100L250 118Z"} />
      {Array.from({ length: 13 }, (_, i) => <path key={i} d={`M${62 + i * 17} 42V103`} opacity={0.25 + v("sympathetic") * 0.6} />)}
      <path className="physical-solid" d="M45 107H280V123H45Z" />
      <path strokeWidth={3 + hardness * 8} d={`M${105 + hardness * 80} 64v30m-10-30h20`} />
    </g>}
    {family === "epiano" && <g>
      <path className="physical-body" d="M45 110H310V123H45Z" />
      <path strokeWidth={model === 1 ? 7 : 3} d="M75 56H276 M75 56V106" />
      <circle className="physical-solid" cx={245} cy={75 + v("pickup_distance") * 25} r="12" />
      <path strokeWidth={4 + hardness * 7} d="M155 75V103m-12-28h24" />
      <path className="physical-guide" d="M230 95Q245 110 260 95 M222 100Q245 125 268 100" />
    </g>}
    {family === "pluck" && <g>
      <path className="physical-body" d={model === 3 ? "M70 20L285 30L90 125Z" : "M135 48C95 15 40 45 65 75C30 120 115 143 140 102L300 83V64L140 68Z"} />
      {Array.from({ length: model === 3 ? 11 : 6 }, (_, i) => <path key={i} d={model === 3 ? `M${90 + i * 16} 33L90 ${48 + i * 6}` : `M80 ${66 + i * 3}H300`} opacity={0.85 - v("palm_mute", 0) * 0.65} />)}
      <circle cx="110" cy="78" r="13" className="physical-solid" />
      <rect className="physical-contact" x="147" y="56" width={8 + v("palm_mute", 0) * 50} height="40" rx="5" />
    </g>}
    {family === "strings" && <g>
      <path className="physical-body" d="M166 48C110 15 92 62 122 77C86 110 137 142 170 117C203 142 254 110 218 77C248 62 230 15 174 48V18H166Z" />
      {[160, 166, 172, 178].map(x => <path key={x} d={`M${x} 20V120`} />)}
      <path strokeWidth={2 + v("bow_pressure") * 8} d={`M65 ${30 + v("bow_position") * 80}L285 ${70 + v("bow_position") * 60}`} />
      <path className="physical-guide" strokeDasharray={`${3 + v("bow_speed") * 10} 5`} d="M70 135H290" />
    </g>}
    {family === "winds" && <g>
      <path className="physical-body" d={model === 0 ? "M58 62H300V83H58Z" : model === 1 ? "M95 36H118L240 106L278 93L290 115L244 133Z" : "M98 25Q125 10 137 43L225 105Q250 130 275 75L302 85Q275 150 228 131Z"} />
      {Array.from({ length: 6 }, (_, i) => <circle key={i} cx={135 + i * 22} cy={model === 0 ? 72 : 55 + i * 11} r="5" />)}
      {[0, 1, 2].map(i => <path key={i} strokeWidth={1 + v("breath") * 3} opacity={0.3 + v("breath") * 0.7} d={`M25 ${50 + i * 14}Q45 ${35 + i * 14} 70 ${50 + i * 14}`} />)}
    </g>}
    {family === "brass" && <g>
      <path className="physical-body" d={model === 2 ? "M250 40C70 0 60 140 185 124C250 110 190 45 145 68C95 100 230 120 290 53L310 103L250 91" : `M65 57H245L310 ${35 - v("bell_size") * 15}V${110 + v("bell_size") * 12}L245 87H108Q70 87 90 110H225V96H112`} />
      {[140, 165, 190].map(x => <path key={x} d={`M${x} 43v35m-7-35h14`} />)}
      <ellipse cx="310" cy="73" rx={4 + v("mute", 0) * 12} ry="28" className="physical-contact" />
      <path strokeWidth={1 + v("mouth_pressure") * 6} d="M25 70H65" />
    </g>}
    {family === "mallets" && <g>
      {Array.from({ length: 10 }, (_, i) => <g key={i}>
        <rect className="physical-body" x={45 + i * 27} y={45 + i * 2} width="21" height={65 - i * 4} rx="3" />
        <path opacity={v("resonator")} strokeWidth="8" d={`M${55 + i * 27} ${115 - i * 2}v12`} />
      </g>)}
      <path d={`M${position} 24l22 35`} strokeWidth="4" />
      <circle className="physical-solid" cx={position + 22} cy="59" r={12 - hardness * 6} />
    </g>}
  </svg>;
}

/** Only model the time controls the processor actually reports. */
function PhysicalEnvelope({ ctl, parameters, label }: { ctl: DeviceController; parameters: readonly PluginEditorParameter[]; label: string }) {
  const attack = parameters.find(p => p.id === "attack");
  const release = parameters.find(p => p.id === "release" || p.id === "decay");
  if (!attack && !release) return null;
  const time = (p: PluginEditorParameter | undefined) => p ? 12 + 50 * Math.sqrt(Math.min(1, ctl.value(p.id) / p.maximum)) : 0;
  const rise = time(attack);
  const fall = time(release);
  return <figure className="physical-envelope">
    <figcaption>{label}</figcaption>
    <svg viewBox="0 0 200 78" role="img" aria-label={label}>
      <path d="M4 69H196 M4 15H196" className="physical-envelope-grid" />
      <path d={`M4 69 L${4 + rise} 15 H${196 - fall} L196 69`} className="physical-envelope-curve" />
    </svg>
    <div>{[attack, release].filter(p => p !== undefined).map(p => <span key={p.id}>{formatPhysicalParameter(ctl.value(p.id), p)}</span>)}</div>
  </figure>;
}

/** Dedicated family layouts, with metadata-driven fallback for future parameters. */
export function PhysicalDevice({ ctl, parameters, pluginId }: DeviceProps) {
  const { t } = useI18n();
  const pt = (key: keyof typeof physicalEn) => t(key);
  const raw = pluginId.toLowerCase().replace(/^builtin:/, "").replace(/^float\./, "");
  const family: Family = raw in FAMILIES ? raw as Family : "piano";
  const config = FAMILIES[family];
  const label = (key: string, fallback: string) => key in physicalEn ? pt(key as keyof typeof physicalEn) : fallback;
  const model = parameters.find(p => p.id === "model");
  const options = model && Number.isFinite(model.minimum) && Number.isFinite(model.maximum) ? Array.from({ length: Math.max(0, Math.min(128, Math.floor(model.maximum) - Math.ceil(model.minimum) + 1)) }, (_, i) => {
    const value = Math.ceil(model.minimum) + i;
    return { value, label: label(`physical.float.${family}.${value}`, pt("physical.modelFallback").replace("{number}", String(value))) };
  }) : [];
  const groups = [...config.groups.map(g => g.split(" ").filter(Boolean)), ["poly", "tune", "stereo_width", "level"]];
  const assigned = new Set(groups.flat());
  groups.push(parameters.filter(p => p.id !== "model" && !assigned.has(p.id)).map(p => p.id));
  const title = t(`physical.float.${family}.name`);
  return <div className={`device-physical physical-${family}`} style={{ "--physical-accent": config.accent } as CSSProperties} aria-label={title}>
    <header className="physical-header">
      <div className="physical-identity"><span className="physical-series">FLOAT / {String(Object.keys(FAMILIES).indexOf(family) + 1).padStart(2, "0")}</span><h2>{title}</h2><p>{t(`instrument.${family}.description`)}</p></div>
      <DeviceHeaderControls><div className="physical-model"><span className="physical-caption">{pt("physical.model")}</span>{model && <DeviceSegmented ctl={ctl} id="model" label={pt("physical.model")} options={options} />}</div></DeviceHeaderControls>
    </header>
    <div className="physical-bench">
      <figure className="physical-display"><InstrumentVisual family={family} ctl={ctl} model={Math.round(ctl.value("model"))} /><figcaption>{pt("physical.visualHint")}</figcaption></figure>
      <PhysicalEnvelope ctl={ctl} parameters={parameters} label={pt("physical.envelope")} />
      <div className="physical-readout"><span>{pt("physical.model")}</span><strong>{options.find(o => o.value === Math.round(ctl.value("model")))?.label}</strong><span>{pt("physical.exciter")} → {pt("physical.resonator")} → {pt("physical.output")}</span></div>
    </div>
    <div className="physical-controls">
      <div className="physical-sections">{groups.map((ids, index) => {
        const members = ids.map(id => parameters.find(p => p.id === id)).filter((p): p is PluginEditorParameter => Boolean(p));
        if (!members.length) return null;
        // Families with fewer sections still keep output and fallback in their fixed semantic slots.
        const section = index === config.groups.length ? "output" : index === config.groups.length + 1 ? "other" : SECTIONS[index];
        return <section className="physical-group" key={index} aria-label={pt(`physical.${section}`)}><h3><span>{String(index + 1).padStart(2, "0")}</span>{pt(`physical.${section}`)}</h3><div className="physical-knobs" style={{ "--physical-columns": members.length } as CSSProperties}>{members.map(p => {
          const name = label(`physical.parameter.${p.id}`, p.name);
          return <div className="physical-control" key={p.id} title={name}>{p.id === "mono_legato" ? <DeviceSwitch ctl={ctl} id={p.id} label={name} /> : <DeviceKnob ctl={ctl} id={p.id} label={name} format={v => formatPhysicalParameter(v, p)} tone={config.accent} step={p.unit === "voices" ? 1 : undefined} entry={physicalParameterEntry(p)} />}</div>;
        })}</div></section>;
      })}</div>
    </div>
  </div>;
}
