import { useI18n } from "../../i18n";
import { physicalEn } from "../../locales/en";
import { physicalJa } from "../../locales/ja";
import type { PluginEditorParameter } from "../../types";
import type { DeviceProps } from "./BuiltinDeviceHost";
import { DeviceKnob, DeviceSegmented, LevelMeter } from "./DeviceControls";

const GROUPS = ["tone", "envelope", "performance", "output", "other"] as const;
type Group = typeof GROUPS[number];

// Parameter IDs are stable; classify common meanings without enumerating each instrument.
function groupOf(id: string): Group {
  if (/(attack|decay|sustain|release|envelope)/i.test(id)) return "envelope";
  if (/(level|gain|volume|output|pan|width)/i.test(id)) return "output";
  if (/(velocity|dynamics|tune|pitch|vibrato|legato|poly|pressure)/i.test(id)) return "performance";
  if (/(body|brightness|hardness|stiffness|damp|pluck|pick|filter|tone|resonan|mute|detune|noise)/i.test(id)) return "tone";
  return "other";
}

function formatParameter(value: number, parameter: PluginEditorParameter): string {
  const number = Number(value.toFixed(2)).toString();
  return parameter.unit ? `${number} ${parameter.unit}` : number;
}

/** Metadata-driven editor shared by the physical instrument family. */
export function PhysicalDevice({ ctl, meters, parameters, pluginId }: DeviceProps) {
  const { t, language } = useI18n();
  const labels: Record<keyof typeof physicalEn, string> = language === "ja" ? physicalJa : physicalEn;
  const model = parameters.find((parameter) => parameter.id === "model");
  const id = pluginId.toLowerCase().replace(/^builtin:/, "");
  const options = model && Number.isFinite(model.minimum) && Number.isFinite(model.maximum)
    ? Array.from({ length: Math.max(0, Math.min(128, Math.floor(model.maximum) - Math.ceil(model.minimum) + 1)) }, (_, index) => {
        const value = Math.ceil(model.minimum) + index;
        const key = `physical.${id}.${value}`;
        return { value, label: key in labels ? labels[key as keyof typeof physicalEn] : labels["physical.modelFallback"].replace("{number}", String(value)) };
      })
    : [];

  return (
    <div className="device-layout device-physical" aria-label={labels[`physical.${id}.name` as keyof typeof physicalEn]}>
      {model && <DeviceSegmented ctl={ctl} id="model" label={labels["physical.model"]} options={options} />}
      <div className="device-controls-row">
        {GROUPS.map((group) => {
          const members = parameters.filter((parameter) => parameter.id !== "model" && groupOf(parameter.id) === group);
          return members.length > 0 && (
            <section key={group} className="physical-group" aria-label={labels[`physical.${group}`]}>
              <h3>{labels[`physical.${group}`]}</h3>
              <div className="device-knob-group">
                {members.map((parameter) => <DeviceKnob key={parameter.id} ctl={ctl} id={parameter.id} label={labels[`physical.parameter.${parameter.id}` as keyof typeof physicalEn] ?? parameter.name} format={(value) => formatParameter(value, parameter)} />)}
              </div>
            </section>
          );
        })}
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
      </div>
    </div>
  );
}
