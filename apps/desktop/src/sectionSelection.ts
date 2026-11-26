import type { Batch } from "./types";
import type { SongSection } from "./songMap";

type SectionRange = Pick<SongSection, "id" | "name" | "start" | "end">;

export interface SectionSelectionDeps {
  /** Sends a Command batch through CommandBus (App's `applyBatch`); resolves false on failure. */
  applyBatch: (batch: Batch) => Promise<boolean> | boolean | void;
  /** Runtime transport seek (not project state), same IPC the timeline ruler click uses. */
  seek: (sample: number) => Promise<unknown> | void;
  /** Zoom the timeline viewport (view state only). */
  focusRange: (start: number, end: number) => void;
  fit: () => void;
  play?: () => Promise<unknown>;
  label: (section: SectionRange) => string;
  /** False while recording: the playhead must not jump, and the loop is left untouched. */
  canMove: boolean;
}

/**
 * Single entry point for choosing a section, shared by the sidebar list and the top song map.
 * - Section: zoom to it, set the loop region to exactly start..end (enabled, one undo step via
 *   `set_loop_region`, same command as the ruler loop drag), then seek the playhead to start.
 *   The seek runs only after the command was accepted so a rejected batch never moves the playhead.
 * - Whole song (null): zoom to fit only. The loop region/enabled state is deliberately kept.
 */
export async function applySectionSelection(section: SectionRange | null, deps: SectionSelectionDeps): Promise<void> {
  if (!section) { deps.fit(); return; }
  deps.focusRange(section.start, section.end);
  if (!deps.canMove || section.end <= section.start) return;
  const ok = await deps.applyBatch({
    label: deps.label(section),
    commands: [{ kind: "set_loop_region", payload: { enabled: true, start_sample: section.start, end_sample: section.end } }],
  });
  if (ok === false) return;
  await deps.seek(section.start);
  await deps.play?.();
}
