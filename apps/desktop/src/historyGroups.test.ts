import { describe, expect, it } from "vitest";
import { groupHistory } from "./historyGroups";
import type { HistoryEntry } from "./types";

function entry(id: number, group?: string): HistoryEntry {
  return {
    history_entry_id: id,
    actor: { type: "user" },
    label: `e${id}`,
    timestamp: id,
    diff_summary: { change_count: 1, affected_entities: 1, destructive_effects: 0, operations: [] },
    diff: { changes: [], impact: { affected_entities: 0, destructive_effects: 0 } },
    source: "ai",
    action_id: "x",
    undo_label: `u${id}`,
    undo_group: group ? { id: group, label: `Group ${group}` } : null,
    base_snapshot_id: "1",
    resulting_snapshot_id: "2",
  };
}

describe("groupHistory", () => {
  it("folds consecutive entries of one undo group into a single row", () => {
    const rows = groupHistory([entry(1), entry(2, "a"), entry(3, "a"), entry(4, "a"), entry(5)]);
    expect(rows.map((row) => row.kind)).toEqual(["single", "group", "single"]);
    const group = rows[1];
    if (group.kind !== "group") throw new Error("expected group");
    expect(group.label).toBe("Group a");
    expect(group.entries.map((e) => e.history_entry_id)).toEqual([2, 3, 4]);
  });

  it("keeps a lone grouped entry and separated groups apart", () => {
    const rows = groupHistory([entry(1, "a"), entry(2, "b"), entry(3, "b"), entry(4, "a")]);
    expect(rows.map((row) => row.kind)).toEqual(["single", "group", "single"]);
  });

  it("leaves entries without a group untouched", () => {
    expect(groupHistory([entry(1), entry(2)]).every((row) => row.kind === "single")).toBe(true);
  });
});
