import type { HistoryEntry } from "./types";

export type HistoryRow =
  | { kind: "single"; entry: HistoryEntry }
  | { kind: "group"; id: string; label: string; entries: HistoryEntry[] };

/**
 * Folds consecutive entries that share an undo group into one row, because one
 * Undo reverts the whole group. A group of one entry stays a plain row.
 */
export function groupHistory(entries: HistoryEntry[]): HistoryRow[] {
  const rows: HistoryRow[] = [];
  for (const entry of entries) {
    const group = entry.undo_group ?? null;
    const last = rows[rows.length - 1];
    if (group && last?.kind === "group" && last.id === group.id) {
      last.entries.push(entry);
    } else if (group) {
      rows.push({ kind: "group", id: group.id, label: group.label, entries: [entry] });
    } else {
      rows.push({ kind: "single", entry });
    }
  }
  return rows.map((row) =>
    row.kind === "group" && row.entries.length === 1 ? { kind: "single", entry: row.entries[0] } : row,
  );
}
