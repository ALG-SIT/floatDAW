import { invoke } from "@tauri-apps/api/core";
import type { ProjectAnalysisResult } from "./types";

export type AnalysisScope = "project" | "loop" | "section";
export type AnalysisRequest = {
  range: ProjectAnalysisResult["range"] | null;
  sectionId?: string;
};
type Entry = {
  status: "idle" | "loading" | "done" | "error";
  result: ProjectAnalysisResult | null;
  error: string | null;
  measuredAt: number | null;
  request: AnalysisRequest | null;
};
export const emptyAnalysis: Entry = { status: "idle", result: null, error: null, measuredAt: null, request: null };

/** Owned by the open project, including while the Analysis tab is unmounted. */
export function createAnalysisStore() {
  const listeners = new Set<() => void>();
  let state = { scope: "project" as AnalysisScope, entries: new Map<AnalysisScope, Entry>() };
  function publish(next: typeof state) {
    state = next;
    for (const listener of listeners) listener();
  }
  function put(key: AnalysisScope, entry: Entry) {
    publish({ ...state, entries: new Map(state.entries).set(key, entry) });
  }
  return {
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    snapshot: () => state,
    select(scope: AnalysisScope) { if (state.scope !== scope) publish({ ...state, scope }); },
    async analyze(key: AnalysisScope, request: AnalysisRequest) {
      const previous = state.entries.get(key) ?? emptyAnalysis;
      if (previous.status === "loading") return;
      put(key, { ...previous, status: "loading", error: null });
      try {
        const result = await invoke<ProjectAnalysisResult>("analyze_project", { range: request.range });
        put(key, { status: "done", result, measuredAt: Date.now(), error: null, request });
      } catch (err) {
        put(key, { ...previous, status: "error", error: String(err) });
      }
    },
  };
}
