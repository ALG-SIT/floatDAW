import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ProjectAnalysisResult } from "./types";

/**
 * Module-level store for the Analysis tab. The panel unmounts when the user switches context tabs,
 * so the result, scope, error, in-flight request and accumulated track peaks live here instead of
 * in component state. A request started before unmount still lands here when it resolves.
 */
export type AnalysisScope = "project" | "loop";
export type AnalysisStatus = "idle" | "loading" | "done" | "error";

export interface AnalysisState {
  scope: AnalysisScope;
  status: AnalysisStatus;
  result: ProjectAnalysisResult | null;
  error: string | null;
  /** Highest linear peak seen per track id since the last reset. */
  peaks: Record<string, number>;
}

const INITIAL: AnalysisState = { scope: "project", status: "idle", result: null, error: null, peaks: {} };

let state: AnalysisState = INITIAL;
let requestId = 0;
const listeners = new Set<() => void>();

function set(patch: Partial<AnalysisState>) {
  state = { ...state, ...patch };
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getAnalysisState(): AnalysisState {
  return state;
}

/** React hook returning the current analysis state snapshot. */
export function useAnalysisStore(): AnalysisState {
  return useSyncExternalStore(subscribe, getAnalysisState, getAnalysisState);
}

export function setAnalysisScope(scope: AnalysisScope) {
  if (state.scope !== scope) set({ scope });
}

/** Runs the offline analysis; only the most recent request may write its outcome. */
export async function runAnalysis(range: { start_sample: number; end_sample: number } | null): Promise<void> {
  const id = ++requestId;
  set({ status: "loading", error: null });
  try {
    const next = await invoke<ProjectAnalysisResult>("analyze_project", { range });
    if (id !== requestId) return;
    set({ result: next, status: "done" });
  } catch (err) {
    if (id !== requestId) return;
    set({ error: String(err), status: "error" });
  }
}

/** Folds live per-track levels into the peak-hold map. */
export function accumulateTrackPeaks(levels: Record<string, [number, number]>) {
  let next: Record<string, number> | null = null;
  for (const [id, [l, r]] of Object.entries(levels)) {
    const peak = Math.max(l, r);
    if (peak > (next?.[id] ?? state.peaks[id] ?? 0)) {
      next ??= { ...state.peaks };
      next[id] = peak;
    }
  }
  if (next) set({ peaks: next });
}

export function resetTrackPeaks() {
  if (Object.keys(state.peaks).length > 0) set({ peaks: {} });
}

/** Test helper: drops all state and invalidates in-flight requests. */
export function resetAnalysisForTest() {
  requestId += 1;
  state = INITIAL;
  for (const listener of listeners) listener();
}
