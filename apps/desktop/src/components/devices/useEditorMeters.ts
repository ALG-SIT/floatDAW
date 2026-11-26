import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { PluginEditorMeters } from "../../types";

export const METER_FLOOR_DB = -60;

/** Display-ready meter values after ballistics. */
export interface DeviceMeters {
  /** True while the processor is running audio (frames advanced recently). */
  live: boolean;
  inputDb: number;
  outputDb: number;
  /** Input peak hold, released after {@link PEAK_HOLD_MS}. */
  inputHoldDb: number;
  outputHoldDb: number;
  /** Positive gain reduction with a fast attack and slower release. */
  gainReductionDb: number;
  /** Recent gain reduction, oldest first, one entry per poll. */
  reductionHistory: number[];
  /** Recent input level, oldest first, one entry per poll. */
  inputHistory: number[];
  spectrum: PluginEditorMeters["spectrum"];
  drum?: { levels: number[]; holds: number[] };
  positionSample?: number;
}

const PEAK_HOLD_MS = 1500;
const LEVEL_FALL_DB_PER_S = 24;
const REDUCTION_RELEASE_DB_PER_S = 30;
const IDLE_AFTER_MS = 400;
const HISTORY_LENGTH = 120;
const IDLE_POLL_MS = 250;

export const EMPTY_METERS: DeviceMeters = {
  live: false,
  inputDb: METER_FLOOR_DB,
  outputDb: METER_FLOOR_DB,
  inputHoldDb: METER_FLOOR_DB,
  outputHoldDb: METER_FLOOR_DB,
  gainReductionDb: 0,
  reductionHistory: [],
  inputHistory: [],
  spectrum: null,
};

/**
 * Polls the editor's own instance meters sequentially while the window is visible.
 *
 * Levels fall at a fixed rate instead of jumping to the newest drained peak, so the
 * bars read like hardware meters at a modest IPC rate.
 */
export function useEditorMeters(instanceId: string, enabled: boolean, intervalMs = 50): DeviceMeters {
  const [meters, setMeters] = useState<DeviceMeters>(EMPTY_METERS);
  const state = useRef({
    last: EMPTY_METERS,
    lastFrames: -1,
    lastAdvanceAt: 0,
    lastTickAt: 0,
    inputHoldAt: 0,
    outputHoldAt: 0,
    drumHoldAt: Array<number>(10).fill(0),
  });

  useEffect(() => {
    if (!enabled) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | null = null;

    // Back off while idle: nothing moves, but playback starting must still show up quickly.
    const schedule = (idle = false) => {
      if (!stopped) timer = setTimeout(() => void tick(), idle ? Math.max(intervalMs, IDLE_POLL_MS) : intervalMs);
    };

    const tick = async () => {
      if (stopped) return;
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        // M06: a hidden editor window has nothing to animate. Back off instead
        // of waking 20x/s just to skip the IPC call.
        schedule(true);
        return;
      }
      let reading: PluginEditorMeters | null = null;
      try {
        reading = await invoke<PluginEditorMeters | null>("get_plugin_editor_meters", { instanceId });
      } catch {
        reading = null;
      }
      if (stopped) return;
      const now = Date.now();
      const s = state.current;
      const dt = s.lastTickAt ? Math.min(0.5, (now - s.lastTickAt) / 1000) : intervalMs / 1000;
      s.lastTickAt = now;
      if (reading && typeof reading.processed_frames === "number" && reading.processed_frames !== s.lastFrames) {
        if (s.lastFrames >= 0) s.lastAdvanceAt = now;
        s.lastFrames = reading.processed_frames;
      }
      const live = now - s.lastAdvanceAt < IDLE_AFTER_MS;
      const prev = s.last;
      const fall = (previous: number, next: number | null | undefined) =>
        Math.max(Math.max(METER_FLOOR_DB, next ?? METER_FLOOR_DB), previous - LEVEL_FALL_DB_PER_S * dt);
      const inputDb = fall(prev.inputDb, live ? reading?.input_peak_db : null);
      const outputDb = fall(prev.outputDb, live ? reading?.output_peak_db : null);
      let inputHoldDb = prev.inputHoldDb;
      if (inputDb >= inputHoldDb || now - s.inputHoldAt > PEAK_HOLD_MS) {
        inputHoldDb = inputDb;
        s.inputHoldAt = now;
      }
      let outputHoldDb = prev.outputHoldDb;
      if (outputDb >= outputHoldDb || now - s.outputHoldAt > PEAK_HOLD_MS) {
        outputHoldDb = outputDb;
        s.outputHoldAt = now;
      }
      const targetReduction = live ? Math.max(0, reading?.gain_reduction_db ?? 0) : 0;
      const gainReductionDb = Math.max(targetReduction, prev.gainReductionDb - REDUCTION_RELEASE_DB_PER_S * dt);
      const push = (history: number[], value: number) => {
        const next = history.length >= HISTORY_LENGTH ? history.slice(1) : history.slice();
        next.push(value);
        return next;
      };
      const raw = reading?.drum_peaks;
      const levels = raw && [...raw.pads_db, ...raw.output_db].map((peak, i) => fall(prev.drum?.levels[i] ?? METER_FLOOR_DB, peak));
      const holds = levels?.map((level, i) => {
        const prior = prev.drum?.holds[i] ?? METER_FLOOR_DB;
        if (level >= prior || now - s.drumHoldAt[i] > PEAK_HOLD_MS) {
          s.drumHoldAt[i] = now;
          return level;
        }
        return prior;
      });
      const next: DeviceMeters = {
        drum: levels && holds ? { levels, holds } : undefined,
        positionSample: reading?.position_sample ?? prev.positionSample,
        live,
        inputDb,
        outputDb,
        inputHoldDb,
        outputHoldDb,
        gainReductionDb,
        reductionHistory: push(prev.reductionHistory, gainReductionDb),
        inputHistory: push(prev.inputHistory, inputDb),
        spectrum: reading?.spectrum ?? null,
      };
      s.last = next;
      setMeters(next);
      schedule(!live && inputDb <= METER_FLOOR_DB && outputDb <= METER_FLOOR_DB && gainReductionDb <= 0);
    };

    void tick();
    return () => {
      stopped = true;
      if (timer !== null) clearTimeout(timer);
    };
  }, [enabled, instanceId, intervalMs]);

  return meters;
}
