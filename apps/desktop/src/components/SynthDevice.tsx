import React from "react";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import EffectParamSlider from "./EffectParamSlider";

export const SYNTH_DEFAULTS: Record<string, number> = {
  waveform: 2,
  attack_ms: 10,
  decay_ms: 180,
  sustain: 0.7,
  release_ms: 350,
  filter_cutoff_hz: 8000,
  filter_resonance: 0.1,
  filter_env_amount: 0.25,
  velocity_sensitivity: 0.8,
  gain_db: -12,
};

export const SYNTH_PRESETS = [
  { id: "lead", values: { waveform: 2, attack_ms: 5, decay_ms: 120, sustain: 0.62, release_ms: 140, filter_cutoff_hz: 6500, filter_resonance: 0.32, filter_env_amount: 0.48, velocity_sensitivity: 0.75, gain_db: -13 } },
  { id: "bass", values: { waveform: 3, attack_ms: 3, decay_ms: 180, sustain: 0.68, release_ms: 120, filter_cutoff_hz: 620, filter_resonance: 0.28, filter_env_amount: 0.62, velocity_sensitivity: 0.65, gain_db: -10 } },
  { id: "pad", values: { waveform: 1, attack_ms: 850, decay_ms: 1200, sustain: 0.82, release_ms: 2400, filter_cutoff_hz: 3400, filter_resonance: 0.14, filter_env_amount: 0.3, velocity_sensitivity: 0.55, gain_db: -15 } },
  { id: "pluck", values: { waveform: 2, attack_ms: 1, decay_ms: 145, sustain: 0.08, release_ms: 110, filter_cutoff_hz: 2400, filter_resonance: 0.36, filter_env_amount: 0.9, velocity_sensitivity: 0.9, gain_db: -11 } },
  { id: "keys", values: { waveform: 0, attack_ms: 8, decay_ms: 420, sustain: 0.48, release_ms: 680, filter_cutoff_hz: 7200, filter_resonance: 0.08, filter_env_amount: 0.18, velocity_sensitivity: 0.95, gain_db: -9 } },
] as const;

export type SynthPreset = (typeof SYNTH_PRESETS)[number];

export const SYNTH_WAVEFORMS = ["sine", "triangle", "saw", "square"] as const;
export type SynthWaveform = (typeof SYNTH_WAVEFORMS)[number];

export interface SynthControlSpec {
  id: string;
  labelKey: MessageKey;
  min: number;
  max: number;
  logarithmic?: boolean;
  unit?: string;
}

export const SYNTH_CONTROLS: SynthControlSpec[] = [
  { id: "attack_ms", labelKey: "synth.attack", min: 0.1, max: 5000, logarithmic: true, unit: "ms" },
  { id: "decay_ms", labelKey: "synth.decay", min: 1, max: 5000, logarithmic: true, unit: "ms" },
  { id: "sustain", labelKey: "synth.sustain", min: 0, max: 1 },
  { id: "release_ms", labelKey: "synth.release", min: 1, max: 10000, logarithmic: true, unit: "ms" },
  { id: "filter_cutoff_hz", labelKey: "synth.cutoff", min: 20, max: 20000, logarithmic: true, unit: "Hz" },
  { id: "filter_resonance", labelKey: "synth.resonance", min: 0, max: 1 },
  { id: "filter_env_amount", labelKey: "synth.filterEnv", min: -1, max: 1 },
  { id: "velocity_sensitivity", labelKey: "synth.velocity", min: 0, max: 1 },
  { id: "gain_db", labelKey: "synth.gain", min: -60, max: 12, unit: "dB" },
];

export interface SynthDeviceProps {
  params: Record<string, number>;
  onCommitParam: (paramId: string, value: number) => Promise<boolean> | void;
  onApplyPreset?: (preset: SynthPreset) => Promise<boolean> | void;
  /** Instance identifier to namespace keys when multiple synth devices are present */
  instanceId?: string;
}

export function SynthDevice({
  params,
  onCommitParam,
  onApplyPreset,
  instanceId = "synth",
}: SynthDeviceProps) {
  const { t } = useI18n();

  const getVal = (id: string) => params[id] ?? SYNTH_DEFAULTS[id] ?? 0;
  const currentWaveformIndex = Math.round(getVal("waveform"));

  return (
    <div className="synth-editor">
      <div className="synth-section">
        <span>{t("synth.waveform")}</span>
        <div className="synth-waveforms" role="radiogroup" aria-label={t("synth.waveform")}>
          {SYNTH_WAVEFORMS.map((waveform, index) => {
            const isSelected = currentWaveformIndex === index;
            return (
              <button
                key={waveform}
                type="button"
                role="radio"
                aria-checked={isSelected}
                className={isSelected ? "active" : ""}
                onClick={() => void onCommitParam("waveform", index)}
              >
                {t(`synth.waveform.${waveform}`)}
              </button>
            );
          })}
        </div>
      </div>

      {onApplyPreset && (
        <div className="synth-presets">
          <span>{t("synth.presets")}</span>
          {SYNTH_PRESETS.map((preset) => (
            <button
              key={preset.id}
              type="button"
              onClick={() => void onApplyPreset(preset)}
            >
              {t(`synth.preset.${preset.id}`)}
            </button>
          ))}
        </div>
      )}

      <div className="synth-controls">
        {SYNTH_CONTROLS.map((control) => {
          const val = getVal(control.id);
          const defaultVal = SYNTH_DEFAULTS[control.id];
          return (
            <EffectParamSlider
              key={`${instanceId}:${control.id}`}
              name={t(control.labelKey)}
              paramId={control.id}
              minimum={control.min}
              maximum={control.max}
              step={control.logarithmic ? 0.1 : 0.01}
              value={val}
              defaultValue={defaultVal}
              logarithmic={control.logarithmic}
              onCommit={(id, next) => onCommitParam(id, next)}
            />
          );
        })}
      </div>
    </div>
  );
}

export default SynthDevice;
