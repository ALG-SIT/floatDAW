import { invoke } from "@tauri-apps/api/core";
import type { ProjectAnalysisResult } from "./types";

export type AnalysisScope = "project" | "loop" | "section";
type Entry = {
  status: "idle" | "loading" | "done" | "error";
  result: ProjectAnalysisResult | null;
  error: string | null;
  measuredAt: number | null;
};
export const emptyAnalysis: Entry = { status: "idle", result: null, error: null, measuredAt: null };

/** Owned by the open project, including while the Analysis tab is unmounted. */
export function createAnalysisStore() {
  const listeners = new Set<() => void>();
  let state = { scope: "project" as AnalysisScope, entries: new Map<string, Entry>() };
  function publish(next: typeof state) {
    state = next;
    for (const listener of listeners) listener();
  }
  function put(key: string, entry: Entry) {
    publish({ ...state, entries: new Map(state.entries).set(key, entry) });
  }
  return {
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    snapshot: () => state,
    select(scope: AnalysisScope) { if (state.scope !== scope) publish({ ...state, scope }); },
    async analyze(key: string, range: ProjectAnalysisResult["range"] | null) {
      const previous = state.entries.get(key) ?? emptyAnalysis;
      if (previous.status === "loading") return;
      put(key, { ...previous, status: "loading", error: null });
      try {
        const result = await invoke<ProjectAnalysisResult>("analyze_project", { range });
        put(key, { status: "done", result, measuredAt: Date.now(), error: null });
      } catch (err) {
        put(key, { ...previous, status: "error", error: String(err) });
      }
    },
  };
}
