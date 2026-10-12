/**
 * Progress of one "refine this proposal" request.
 *
 * `float://ai-progress` events whose request id belongs to a refinement land here instead of in
 * the Partner chat, so refining can run next to a chat message without sharing its request gate.
 */

export interface RefineProgress {
  requestId: string;
  draftId: string;
  /** `Date.now()` when the request was sent. */
  startedAt: number;
  /** Backend stages seen so far, in order, without consecutive repeats. The last one is running. */
  stages: string[];
}

/** Backend stage name -> locale key. Stages without an entry are never shown to the user. */
export const REFINE_STAGE_KEYS = {
  routing: "partner.stageRouting",
  context_preparation: "partner.stageContext",
  generation: "partner.stageGeneration",
  validation: "partner.stageValidation",
} as const;

export type RefineStageKey = (typeof REFINE_STAGE_KEYS)[keyof typeof REFINE_STAGE_KEYS];

export function refineStageKey(stage: string): RefineStageKey | null {
  return (REFINE_STAGE_KEYS as Record<string, RefineStageKey>)[stage] ?? null;
}

export function startRefineProgress(requestId: string, draftId: string, now: number): RefineProgress {
  return { requestId, draftId, startedAt: now, stages: [] };
}

export function applyRefineStage(state: RefineProgress, requestId: string, stage: string): RefineProgress {
  if (requestId !== state.requestId || !refineStageKey(stage)) return state;
  if (state.stages.at(-1) === stage) return state;
  return { ...state, stages: [...state.stages, stage] };
}

/** True when the failure was the user's own cancellation rather than an error. */
export function isCancelledError(message: string): boolean {
  return /cancel/i.test(message);
}
