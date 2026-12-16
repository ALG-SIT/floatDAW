import type { Batch, DiffChange, HistoryEntry } from "./types";
import type { SongSection } from "./songMap";

export type SectionRange = Pick<SongSection, "id" | "name" | "start" | "end">;
export type SectionLoop = { enabled: boolean; start: number; end: number };
export const SECTION_REPEAT_ACTION = "section.repeat";

function taggedAs(value: unknown, type: string): boolean {
  return value !== null && typeof value === "object" && "type" in value && value.type === type;
}

/** CommandBus represents a cycle edit as a project Set with two tagged loop values. */
export function isLoopRegionChange(change: DiffChange): boolean {
  return change.target.type === "project" && change.operation === "set"
    && taggedAs(change.before, "loop_region") && taggedAs(change.after, "loop_region");
}

/** A range drawn or enabled elsewhere belongs to the transport, even at identical bounds. */
export function sectionOwnsLoop(loop: SectionLoop | null, history: readonly HistoryEntry[]): boolean {
  if (!loop?.enabled) return false;
  const entry = history.find(item => item.diff.changes.some(isLoopRegionChange));
  if (entry?.action_id !== SECTION_REPEAT_ACTION || entry.actor.type !== "user" || entry.source !== "ui"
      || entry.diff.changes.length !== 1) return false;
  const after = entry.diff.changes[0].after;
  if (!after || typeof after !== "object" || !("value" in after)) return false;
  const value = after.value;
  return !!value && typeof value === "object" && "loop_enabled" in value && value.loop_enabled === true
    && "loop_start" in value && value.loop_start === loop.start
    && "loop_end" in value && value.loop_end === loop.end;
}

export function isSectionRepeating(section: SectionRange, ownedLoop: SectionLoop | null) {
  return !!ownedLoop?.enabled && section.start === ownedLoop.start && section.end === ownedLoop.end;
}

export interface SectionSelectionDeps {
  applyBatch: (batch: Batch) => Promise<boolean> | boolean;
  seek: (sample: number) => Promise<unknown> | void;
  focusRange: (start: number, end: number) => void;
  fit: () => void;
  play?: () => Promise<unknown>;
  loopLabel: (section: SectionRange) => string;
  disableLabel: string;
  canMove: boolean;
  ownedLoop: SectionLoop | null;
}

function loopBatch(label: string, enabled: boolean, start: number, end: number): Batch {
  return { label, commands: [{ kind: "set_loop_region", payload: { enabled, start_sample: start, end_sample: end } }] };
}

/** Navigation never enables cycle. Returning to the whole song clears only a section-owned cycle. */
export async function applySectionSelection(section: SectionRange | null, deps: SectionSelectionDeps): Promise<boolean> {
  if (!section) {
    if (deps.canMove && deps.ownedLoop?.enabled) {
      const { start, end } = deps.ownedLoop;
      if (!await deps.applyBatch(loopBatch(deps.disableLabel, false, start, end))) return false;
    }
    deps.fit();
    return true;
  }
  deps.focusRange(section.start, section.end);
  if (deps.canMove && section.end > section.start) {
    await deps.seek(section.start);
    await deps.play?.();
  }
  return true;
}

/** The dedicated repeat control changes cycle only; it never seeks or starts playback. */
export async function toggleSectionRepeat(section: SectionRange, deps: SectionSelectionDeps): Promise<boolean> {
  if (!deps.canMove || section.end <= section.start) return false;
  const enabled = !isSectionRepeating(section, deps.ownedLoop);
  return await deps.applyBatch(loopBatch(enabled ? deps.loopLabel(section) : deps.disableLabel, enabled, section.start, section.end));
}
