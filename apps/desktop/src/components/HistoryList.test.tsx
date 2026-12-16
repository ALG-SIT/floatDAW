// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { HistoryList } from "./HistoryList";
import { I18nProvider } from "../i18n";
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

it("renders Japanese effect operations without altering AI text or stored labels", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.createElement("div");
  const root = createRoot(host);
  const target = { type: "effect", id: "instance" } as const;
  const pluginId = { backend: "built_in", id: "float.eq" } as const;
  const effect = (enabled: boolean) => ({ type: "effect", value: { id: "instance", plugin_id: pluginId, enabled } });
  const param = (value: number) => ({ type: "effect_param", value });
  const make = (id: number, label: string, before: unknown, after: unknown): HistoryEntry => ({
    ...entry(id), label, diff: { ...entry(id).diff, changes: [{ target, operation: "set", before, after, quantize_error_samples: null }] },
  });
  const bypass = make(3, "float.eqをバイパス", effect(true), effect(false));
  const enable = make(4, "Enable plugin", effect(false), effect(true));
  const adjust = make(5, "Adjust plugin parameters", param(0), param(1));
  const ai = { ...make(6, "Enable plugin", effect(false), effect(true)), actor: { type: "ai", session_id: "session" } as const, source: "ai" as const };
  const project = { history: [ai, adjust, bypass], redo_history: [enable], tracks: [],
    prior_history: [], prior_history_truncated: false, can_undo: true, can_redo: true };
  try {
    await act(async () => root.render(<I18nProvider initialLanguage="ja"><HistoryList project={project} busy={false}
      effectName={id => id.id === pluginId.id ? "Float EQ" : id.id} onUndo={() => {}} onRedo={() => {}} /></I18nProvider>));
    expect([...host.querySelectorAll(".hist-text strong")].map(node => node.textContent)).toEqual([
      "Float EQ を有効化", "Enable plugin", "プラグインのパラメーターを調整", "Float EQ をバイパス",
    ]);
    expect(enable.label).toBe("Enable plugin");
    expect(bypass.label).toBe("float.eqをバイパス");
  } finally {
    await act(async () => root.unmount());
    vi.unstubAllGlobals();
  }
});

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
