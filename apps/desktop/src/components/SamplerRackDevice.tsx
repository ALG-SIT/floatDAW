import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import EffectParamSlider from "./EffectParamSlider";
import { SAMPLER_ZONE_COUNT, ZONE_COLORS, samplerZoneId } from "./devices/SamplerDevice";
import { noteName } from "./devices/deviceMath";
import type { PluginEditorMediaSlot } from "../types";

const KEY_VELOCITY = 100;

export interface SamplerRackDeviceProps {
  instanceId: string;
  /** Persisted parameter values for this instance. */
  params: Record<string, number>;
  /** Project revision; a change means the zones may hold different samples. */
  revision: number;
  onCommitParam: (paramId: string, value: number) => void;
}

/**
 * The sampler as it appears in the track's device chain.
 *
 * A column of sixty-four sliders would be useless in a strip this narrow. What
 * the chain is worth here is the state of the instrument — which zones hold a
 * sample and where each one sits on the keyboard — plus a way to hear one.
 * Mapping and shaping live in the editor window.
 */
export default function SamplerRackDevice({ instanceId, params, revision, onCommitParam }: SamplerRackDeviceProps) {
  const { t } = useI18n();
  const [slots, setSlots] = useState<readonly (PluginEditorMediaSlot | null)[]>([]);
  const held = useRef<number | null>(null);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const state = await invoke<{ media_slots?: (PluginEditorMediaSlot | null)[] }>(
          "get_plugin_editor_state",
          { instanceId },
        );
        if (!cancelled) setSlots(state?.media_slots ?? []);
      } catch {
        // The sampler still plays without its sample names; showing none is honest.
        if (!cancelled) setSlots([]);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [instanceId, revision]);

  const release = useCallback(() => {
    const note = held.current;
    if (note === null) return;
    held.current = null;
    void invoke("trigger_instrument_note", { instanceId, note, velocity: 0 }).catch(() => undefined);
  }, [instanceId]);
  useEffect(() => release, [release]);

  const audition = (note: number) => {
    release();
    held.current = note;
    void invoke("trigger_instrument_note", { instanceId, note, velocity: KEY_VELOCITY }).catch(() => undefined);
  };

  return (
    <div className="sampler-rack">
      <div className="sampler-rack-zones" aria-label={t("device.sampler.zoneSelector")}>
        {Array.from({ length: SAMPLER_ZONE_COUNT }, (_, zone) => {
          const sample = slots[zone] ?? null;
          const root = Math.round(params[`${samplerZoneId(zone)}_root_note`] ?? 60);
          return (
            <button
              key={zone}
              type="button"
              data-rack-zone={samplerZoneId(zone)}
              disabled={!sample}
              className={`sampler-rack-zone ${sample ? "loaded" : ""}`}
              style={{ ["--zone-color" as string]: ZONE_COLORS[zone % ZONE_COLORS.length] }}
              aria-label={t("sampler.zoneAction", { zone: zone + 1, note: noteName(root) })}
              title={sample ? sample.name : t("sampler.zoneEmpty")}
              onPointerDown={() => audition(root)}
              onPointerUp={release}
              onPointerLeave={release}
              onKeyDown={(event) => {
                if (event.key !== "Enter" && event.key !== " ") return;
                event.preventDefault();
                audition(root);
              }}
              onKeyUp={release}
            >
              <span className="sampler-rack-zone-name">{sample ? sample.name : t("sampler.zoneEmpty")}</span>
              <span className="sampler-rack-zone-note">{noteName(root)}</span>
            </button>
          );
        })}
      </div>
      <EffectParamSlider
        name={t("device.output")}
        paramId="gain_db"
        minimum={-60}
        maximum={12}
        step={0.1}
        value={params.gain_db ?? -6}
        defaultValue={-6}
        onCommit={(paramId, value) => onCommitParam(paramId, value)}
      />
      <small className="sampler-rack-hint">{t("sampler.rackHint")}</small>
    </div>
  );
}
