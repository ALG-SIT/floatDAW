/**
 * Live activity timeline of one Partner run.
 *
 * `float://ai-progress` events are folded into an ordered list of entries. Completed work is
 * appended to, never replaced, so the user can see what the Partner already did while it moves on.
 */

export type ActivityStatus = "running" | "ok" | "failed";
export type ActivityPhase = "verifying" | "settling";

export type ActivityEntry = { started?:number; ended?:number; stream?:string } & (
  | { kind: "narration"; id: string; turn: number; text: string; streaming: boolean }
  | { kind: "thinking"; id: string; turn: number; text: string; streaming: boolean }
  | { kind: "step"; id: string; stepId: string; tool: string; status: ActivityStatus; label?: string; target?: string; detail?: string }
  | { kind: "phase"; id: string; phase: ActivityPhase; status: Exclude<ActivityStatus, "failed"> }
  | { kind: "notice"; id: string; status: ActivityStatus; title: string; detail: string });

export interface PartnerActivity {
  requestId: string;
  entries: ActivityEntry[];
  /** Latest raw stage name; used only while no entry exists yet. */
  stage: string;
  /** Entries ever created; keeps React keys unique after a narration is dropped. */
  created?: number;
}

export interface PartnerProgressPayload {
  request_id: string;
  stage: string;
  turn?: number;
  kind?: "text" | "thinking";
  delta?: string;
  keep_text?: boolean;
  step_id?: string;
  tool?: string;
  ok?: boolean;
}

export const TOOL_PREFIX = "partner_tool:";

export function emptyActivity(requestId: string): PartnerActivity {
  return { requestId, entries: [], stage: "routing" };
}

/** Closes phases that are still marked running; they end when anything else happens. */
function settlePhases(entries: ActivityEntry[]): ActivityEntry[] {
  if (!entries.some((entry) => entry.kind === "phase" && entry.status === "running")) return entries;
  return entries.map((entry) => entry.kind === "phase" && entry.status === "running" ? { ...entry, ended: Date.now(), status: "ok" as const } : entry);
}

function nextId(state: PartnerActivity, prefix: string): string {
  return `${prefix}-${state.created ?? 0}`;
}

function created(state: PartnerActivity): number {
  return (state.created ?? 0) + 1;
}

export function applyPartnerProgress(state: PartnerActivity, payload: PartnerProgressPayload): PartnerActivity {
  if (payload.request_id !== state.requestId) return state;
  const { stage } = payload;
  let entries = state.entries;

  if (stage === "partner_stream") {
    const { turn, kind, delta } = payload;
    if (turn === undefined || (kind !== "text" && kind !== "thinking") || !delta) return state;
    const entryKind = kind === "text" ? "narration" : "thinking";
    entries = settlePhases(entries);
    const index = entries.findIndex((entry) => entry.kind === entryKind && entry.turn === turn);
    if (index >= 0) {
      const current = entries[index] as Extract<ActivityEntry, { kind: "narration" | "thinking" }>;
      entries = entries.map((entry, i) => i === index ? { ...current, text: current.text + delta, streaming: true } : entry);
    } else {
      entries = [...entries, { kind: entryKind, id: nextId(state, entryKind), turn, text: delta, streaming: true }];
      return { ...state, entries, created: created(state) };
    }
    return { ...state, entries };
  }

  if (stage === "partner_turn_started") return state;

  if (stage === "partner_turn_finished") {
    const { turn, keep_text: keepText } = payload;
    if (turn === undefined) return state;
    entries = entries.flatMap((entry): ActivityEntry[] => {
      if ((entry.kind !== "narration" && entry.kind !== "thinking") || entry.turn !== turn) return [entry];
      if (entry.kind === "narration" && keepText === false) return [];
      return [{ ...entry, streaming: false }];
    });
    return { ...state, entries };
  }

  if (stage.startsWith(TOOL_PREFIX)) {
    const tool = payload.tool ?? stage.slice(TOOL_PREFIX.length);
    const stepId = payload.step_id ?? `${tool}#${state.created ?? 0}`;
    if (entries.some((entry) => entry.kind === "step" && entry.stepId === stepId)) return { ...state, stage };
    entries = [...settlePhases(entries), { kind: "step", id: nextId(state, "step"), stepId, tool, started: Date.now(), status: "running" }];
    return { ...state, entries, stage, created: created(state) };
  }

  if (stage === "partner_tool_finished") {
    const tool = payload.tool;
    const status: ActivityStatus = payload.ok === false ? "failed" : "ok";
    let target = payload.step_id === undefined
      ? -1
      : entries.findIndex((entry) => entry.kind === "step" && entry.stepId === payload.step_id);
    if (target < 0) {
      for (let i = entries.length - 1; i >= 0; i -= 1) {
        const entry = entries[i];
        if (entry.kind === "step" && entry.status === "running" && (tool === undefined || entry.tool === tool)) { target = i; break; }
      }
    }
    if (target < 0) return state;
    entries = entries.map((entry, i) => i === target && entry.kind === "step" ? { ...entry, ended: Date.now(), status } : entry);
    return { ...state, entries };
  }

  if (stage === "partner_verifying" || stage === "validation" || stage === "partner_settling") {
    const phase: ActivityPhase = stage === "partner_settling" ? "settling" : "verifying";
    const last = entries.at(-1);
    if (last?.kind === "phase" && last.phase === phase && last.status === "running") return { ...state, stage };
    entries = [...settlePhases(entries), { kind: "phase", id: nextId(state, "phase"), phase, started: Date.now(), status: "running" }];
    return { ...state, entries, stage, created: created(state) };
  }

  return { ...state, stage };
}

/** Ends everything still in motion once the request is over (answer arrived, failed or cancelled). */
export function finalizeActivity(state: PartnerActivity | undefined): PartnerActivity | undefined {
  if (!state) return state;
  const entries = state.entries.map((entry): ActivityEntry => {
    if (entry.kind === "step" && entry.status === "running") return { ...entry, ended: Date.now(), status: "failed" };
    if (entry.kind === "phase" && entry.status === "running") return { ...entry, ended: Date.now(), status: "ok" };
    if ((entry.kind === "narration" || entry.kind === "thinking") && entry.streaming) return { ...entry, streaming: false };
    return entry;
  });
  return { ...state, entries };
}

/** The entry whose start or end should be announced to screen readers (never streamed text). */
export function latestAnnouncement(entries: ActivityEntry[]): { id: string; entry: Extract<ActivityEntry, { kind: "step" | "phase" }> } | null {
  for (let i = entries.length - 1; i >= 0; i -= 1) {
    const entry = entries[i];
    if (entry.kind === "step" || entry.kind === "phase") return { id: `${entry.id}:${entry.status}`, entry };
  }
  return null;
}
