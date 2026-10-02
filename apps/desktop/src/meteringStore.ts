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
  let nextTracks = currentData.tracks;
  if (data.tracks !== undefined) {
    const updated: Record<string, [number, number]> = {};
    let tracksChanged = false;
    const incomingEntries = Object.entries(data.tracks);
    const prevKeys = Object.keys(currentData.tracks);

    if (incomingEntries.length !== prevKeys.length) {
      tracksChanged = true;
    }

    for (const [trackId, [l, r]] of incomingEntries) {
      const prev = currentData.tracks[trackId];
      if (prev && prev[0] === l && prev[1] === r) {
        // Reuse identical tuple reference to prevent spurious useSyncExternalStore re-renders
        updated[trackId] = prev;
      } else {
        updated[trackId] = [l, r];
        tracksChanged = true;
      }
    }
    if (tracksChanged || incomingEntries.length === 0) {
      nextTracks = updated;
    }
  }

  let nextGr = currentData.gainReduction;
  if (data.gainReduction !== undefined) {
    const updated: Record<string, number> = {};
    let grChanged = false;
    const incomingEntries = Object.entries(data.gainReduction);
    const prevKeys = Object.keys(currentData.gainReduction);

    if (incomingEntries.length !== prevKeys.length) {
      grChanged = true;
    }

    for (const [id, val] of incomingEntries) {
      if (currentData.gainReduction[id] !== val) {
        grChanged = true;
      }
      updated[id] = val;
    }
    if (grChanged || incomingEntries.length === 0) {
      nextGr = updated;
    }
  }

  currentData = {
    ...currentData,
    ...data,
    tracks: nextTracks,
    gainReduction: nextGr,
  };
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

export function resetMeteringForTest() {
  currentData = {
    tracks: {},
    master: null,
    gainReduction: {},
    spectrum: null,
  };
  listeners.clear();
}
