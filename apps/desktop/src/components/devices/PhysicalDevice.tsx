import { DeviceHeaderControls } from "./DeviceFrame";
import type { CSSProperties } from "react";
import { useI18n } from "../../i18n";
import { physicalEn } from "../../locales/en";
import type { PluginEditorParameter } from "../../types";
import type { DeviceProps } from "./BuiltinDeviceHost";
import type { DeviceController } from "./useDeviceController";
import { DeviceKnob, DeviceSegmented, DeviceSwitch } from "./DeviceControls";
import "./physical.css";
import { PhysicalInsight } from "./PhysicalInsight";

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

/** Only model the time controls the processor actually reports. */
function PhysicalEnvelope({ ctl, parameters, label }: { ctl: DeviceController; parameters: readonly PluginEditorParameter[]; label: string }) {
  const attack = parameters.find(p => p.id === "attack");
  const release = parameters.find(p => p.id === "release") ?? parameters.find(p => p.id === "decay");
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
export function PhysicalDevice({ ctl, parameters, pluginId, meters, noteRange, instanceId }: DeviceProps) {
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
    <PhysicalInsight key={instanceId} meters={meters} noteRange={noteRange}
      envelope={parameters.some(p => p.id === "attack" || p.id === "release" || p.id === "decay")
        ? <div className="physical-insight-cell physical-insight-envelope"><PhysicalEnvelope ctl={ctl} parameters={parameters} label={family === "winds" || family === "brass" ? t("loadV5.breath") : pt("physical.envelope")} /></div>
        : undefined} />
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
