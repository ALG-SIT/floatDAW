/**
 * Stage list of one audio import.
 *
 * The backend reports one stage at a time (`float://import-progress`). The UI keeps the whole
 * sequence on screen instead: finished stages stay checked, the running one is highlighted and
 * the rest are dimmed. The order mirrors `facade.rs` (validate, then the media pipeline read ->
 * decode -> resample -> write_proxy, then publish and peaks).
 */

export const IMPORT_STAGE_ORDER = [
  "validate",
  "read",
  "decode",
  "resample",
  "write_proxy",
  "publish",
  "peaks",
] as const;

export type ImportStageName = (typeof IMPORT_STAGE_ORDER)[number];
export type ImportStageStatus = "done" | "current" | "pending";

export interface ImportStageItem {
  stage: ImportStageName;
  status: ImportStageStatus;
}

/**
 * Status of every stage for the stage the backend reported last.
 * `done` finishes all of them; an unknown stage (including `failed`/`cancelled`) leaves the list unstarted.
 */
export function buildImportStages(stage: string | undefined): ImportStageItem[] {
  const index = IMPORT_STAGE_ORDER.indexOf(stage as ImportStageName);
  const finished = stage === "done";
  return IMPORT_STAGE_ORDER.map((name, i) => ({
    stage: name,
    status: finished || i < index ? "done" : i === index ? "current" : "pending",
  }));
}

/** Number of files already imported when file `current` (1-based) is running. */
export function completedFileCount(current: number): number {
  return Math.max(0, current - 1);
}
