import { useSyncExternalStore } from "react";
import { emptyAnalysis, type createAnalysisStore } from "./analysisStore";
import { isLoopRegionChange, type SectionLoop } from "./sectionSelection";
import type { HistoryEntry } from "./types";

type AnalysisSection = { id: string; name: string; start: number; end: number };
type HistoryItem = Pick<HistoryEntry, "base_snapshot_id" | "resulting_snapshot_id" | "diff">;
export type AnalysisChange = "none" | "mix" | "range" | "playback";

export interface AnalysisResultOptions {
  store: ReturnType<typeof createAnalysisStore>;
  revision: number;
  history?: readonly HistoryItem[];
  section?: AnalysisSection;
  loop: SectionLoop | null;
}

function onlyLoopEdits(measuredRevision: number, revision: number, history: readonly HistoryItem[] | undefined) {
  // Desktop history exposes the command's base/result revisions as snapshot IDs.
  // Missing commits (including after undo/redo) do not prove the audio stayed the same.
  const count = revision - measuredRevision;
  return !!history && count > 0 && count <= history.length && history.slice(0, count).every((item, index) =>
    item.resulting_snapshot_id === String(revision - index) && item.base_snapshot_id === String(revision - index - 1)
    && item.diff.changes.length > 0 && item.diff.changes.every(isLoopRegionChange));
}

export function useAnalysisResult({ store, revision, history, loop, section }: AnalysisResultOptions) {
  const { scope, entries } = useSyncExternalStore(store.subscribe, store.snapshot);
  const loopUsable = !!loop?.enabled && loop.end > loop.start;
  const sectionUsable = !!section && section.end > section.start;
  const unavailable = scope === "loop" && !loopUsable || scope === "section" && !sectionUsable;
  const effectiveScope = unavailable && !entries.has(scope) ? "project" : scope;
  const range = effectiveScope === "loop" && loopUsable ? loop : effectiveScope === "section" && sectionUsable ? section : null;
  const { status, result, request, error, measuredAt } = entries.get(effectiveScope) ?? emptyAnalysis;
  const canAnalyze = status !== "loading" && (effectiveScope === "project" || !!range);
  const sectionId = effectiveScope === "section" ? section?.id : undefined;
  let change: AnalysisChange = "none";
  if (result && request && effectiveScope !== "project" && (
    !range || !request.range || request.sectionId !== sectionId || request.range.start_sample !== range.start || request.range.end_sample !== range.end
  )) {
    change = "range";
  } else if (result && result.revision !== revision) {
    change = onlyLoopEdits(result.revision, revision, history)
      ? (effectiveScope === "project" ? "playback" : "none") : "mix";
  }
  const analyze = () => {
    if (!canAnalyze) return;
    void store.analyze(effectiveScope, {
      sectionId, range: range ? { start_sample: range.start, end_sample: range.end } : null,
    });
  };
  return { effectiveScope, status, result, error, measuredAt, analyze, canAnalyze, loopUsable, sectionUsable, change };
}
