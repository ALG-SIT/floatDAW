import { useSyncExternalStore } from "react";
import type { MasterMeterView, TrackMeterLevel, GainReductionView, MasterSpectrumView } from "./types";

export type MeteringData = {
  tracks: Record<string, [number, number]>;
  master: MasterMeterView | null;
  gainReduction: Record<string, number>;
  spectrum: MasterSpectrumView | null;
};

let currentData: MeteringData = {
  tracks: {},
  master: null,
  gainReduction: {},
  spectrum: null,
};

const listeners = new Set<() => void>();

export function updateMetering(data: Partial<MeteringData>) {
  currentData = { ...currentData, ...data };
  for (const l of listeners) l();
}

export function getMetering() {
  return currentData;
}

export function subscribeMetering(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useMeteringStore(): MeteringData {
  return useSyncExternalStore(subscribeMetering, getMetering, getMetering);
}

export function useTrackMeter(trackId: string): [number, number] | undefined {
  return useSyncExternalStore(
    subscribeMetering,
    () => currentData.tracks[trackId],
    () => currentData.tracks[trackId]
  );
}
