import type { ClipDetail, Command } from "./types";
const TICKS_PER_QUARTER = 960_000;

export const QUANTIZE_GRIDS = ["1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64", "1/1t", "1/2t", "1/4t", "1/8t", "1/16t", "1/32t", "1/64t"] as const;
export type QuantizeGrid = typeof QUANTIZE_GRIDS[number];
export type QuantizePreferences = { grid: QuantizeGrid; strength: number; swing: number; quantizeEnd: boolean };
const key = "float.quantize.preferences";
export const defaultQuantizePreferences: QuantizePreferences = { grid: "1/16", strength: 1, swing: 0, quantizeEnd: false };
export function readQuantizePreferences(): QuantizePreferences {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key) ?? "null");
    if (!value || typeof value !== "object") return defaultQuantizePreferences;
    const item = value as Partial<QuantizePreferences>;
    return {
      grid: QUANTIZE_GRIDS.find(grid => grid === item.grid) ?? "1/16",
      strength: typeof item.strength === "number" && Number.isFinite(item.strength) ? Math.max(0, Math.min(1, item.strength)) : 1,
      swing: typeof item.swing === "number" && Number.isFinite(item.swing) ? Math.max(0, Math.min(1, item.swing)) : 0,
      quantizeEnd: item.quantizeEnd === true,
    };
  } catch { return defaultQuantizePreferences; }
}
export function saveQuantizePreferences(value: QuantizePreferences): void {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* preferences remain in memory */ }
}
export function quantizePayload(value: QuantizePreferences) {
  const denominator = Number(value.grid.slice(2).replace("t", ""));
  return { grid: TICKS_PER_QUARTER * 4 / denominator * (value.grid.endsWith("t") ? 2 / 3 : 1), strength: value.strength, ...(value.swing ? { swing: value.swing } : {}), ...(value.quantizeEnd ? { quantize_end: true } : {}) };
}

export function quantizeRegionCommands(clips: ClipDetail[], preferences: QuantizePreferences): Extract<Command, { kind: "quantize_notes" }>[] {
  return clips.flatMap(clip => {
    if (clip.content.type !== "midi" || clip.extent.type !== "musical") return [];
    const start = clip.content.value.local_start;
    const end = start + Math.min(clip.content.value.local_len, clip.extent.len);
    const note_ids = clip.content.value.notes.filter(note => note.start >= start && note.start < end);
    return note_ids.length ? [{ kind: "quantize_notes" as const, payload: { clip_id: clip.clip_id, note_ids, ...quantizePayload(preferences) } }] : [];
  });
}
