// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { HistoryList } from "./HistoryList";
import type { HistoryEntry } from "../types";

function entry(id: number, grouped = false): HistoryEntry {
  return {
    history_entry_id: id, label: `Edit ${id}`, timestamp: 0,
    actor: grouped ? { type: "ai", session_id: "session" } : { type: "user" },
    undo_group: grouped ? { id: "group", label: "Mix edits" } : null,
    source: grouped ? "ai" : "ui", action_id: "set_track_param", undo_label: "Edit",
    base_snapshot_id: String(id - 1), resulting_snapshot_id: String(id),
    diff_summary: { change_count: 0, affected_entities: 0, destructive_effects: 0, operations: [] },
    diff: { changes: [], impact: { affected_entities: 0, destructive_effects: 0 } },
  };
}

it("projects replay order as newest first and plans one redo per group through the target", () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.createElement("div");
  const root = createRoot(host);
  const project = { history: [], redo_history: [entry(1, true), entry(2, true), entry(3), entry(4)],
    tracks: [], prior_history: [], prior_history_truncated: false, can_undo: false, can_redo: true };
  const onRedo = vi.fn();
  const render = (busy = false) => act(() => root.render(<HistoryList project={project} busy={busy} onUndo={() => {}} onRedo={onRedo} />));
  try {
    render();
    const buttons = () => Array.from(host.querySelectorAll<HTMLButtonElement>("[data-testid=history-redo-list] button"));
    expect(buttons().map(row => row.getAttribute("aria-label"))).toEqual([
      "Redo to here · Edit 4", "Redo to here · Edit 3", "Redo to here · Mix edits",
    ]);
    const userFilter = Array.from(host.querySelectorAll("button")).find(row => row.textContent === "You");
    act(() => userFilter?.click());
    expect(buttons()).toHaveLength(2);
    act(() => buttons()[1].click());
    expect(onRedo).toHaveBeenCalledExactlyOnceWith([project.redo_history.slice(0, 2), project.redo_history.slice(2, 3)]);
    render(true);
    expect(buttons().every(row => row.disabled)).toBe(true);
  } finally {
    act(() => root.unmount());
    vi.unstubAllGlobals();
  }
});
