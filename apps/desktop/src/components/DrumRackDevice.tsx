import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import EffectParamSlider from "./EffectParamSlider";
import { DRUM_PADS, velocityFromPointer } from "./devices/DrumDevice";
import type { PluginEditorMediaSlot } from "../types";

const KEY_VELOCITY = 110;
const FLASH_MS = 180;

export interface DrumRackDeviceProps {
  instanceId: string;
  /** Persisted parameter values for this instance. */
  params: Record<string, number>;
  /** Project revision; a change means the pads may have new samples. */
  revision: number;
  onCommitParam: (paramId: string, value: number) => void;
}

/**
 * The drum kit as it appears in the track's device chain.
 *
 * The chain strip is far too narrow for the full editor, and a column of forty
 * sliders would be useless there anyway. What a kit is worth in a chain strip
 * is a playing surface: hit a pad to hear it, see at a glance which pads hold
 * samples, and set the kit's level. Everything else lives in the editor window.
 */
export default function DrumRackDevice({ instanceId, params, revision, onCommitParam }: DrumRackDeviceProps) {
  const { t } = useI18n();
  const [flashed, setFlashed] = useState<number | null>(null);
  const [slots, setSlots] = useState<readonly (PluginEditorMediaSlot | null)[]>([]);
  const flashTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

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
        // The kit still plays without its sample names; showing none is honest.
        if (!cancelled) setSlots([]);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [instanceId, revision]);

  useEffect(() => () => {
    if (flashTimer.current) clearTimeout(flashTimer.current);
  }, []);

  const hit = useCallback((index: number, velocity: number) => {
    setFlashed(index);
    if (flashTimer.current) clearTimeout(flashTimer.current);
    flashTimer.current = setTimeout(() => setFlashed(null), FLASH_MS);
    void invoke("trigger_instrument_note", {
      instanceId,
      note: DRUM_PADS[index].note,
      velocity,
    }).catch(() => undefined);
  }, [instanceId]);

  return (
    <div className="drum-rack">
      <div className="drum-rack-pads" aria-label={t("device.drums.padSelector")}>
        {DRUM_PADS.map((pad, index) => {
          const sampled = Boolean(slots[index]);
          const classes = ["drum-rack-pad", sampled ? "sampled" : "", flashed === index ? "hit" : ""];
          return (
            <button
              key={pad.id}
              type="button"
              data-rack-pad={pad.id}
              className={classes.filter(Boolean).join(" ")}
              aria-label={t("drums.padAction", { pad: t(pad.label), note: pad.note })}
              onPointerDown={(event) => {
                const rect = event.currentTarget.getBoundingClientRect();
                hit(index, velocityFromPointer(event.clientY - rect.top, rect.height));
              }}
              onKeyDown={(event) => {
                if (event.key !== "Enter" && event.key !== " ") return;
                event.preventDefault();
                hit(index, KEY_VELOCITY);
              }}
            >
              {t(pad.label)}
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
      <small className="drum-rack-hint">{t("drums.padHint")}</small>
    </div>
  );
}
