import { describe, expect, it } from "vitest";
import { applyRefineStage, isCancelledError, refineStageKey, startRefineProgress } from "./refineProgress";

describe("refineProgress", () => {
  it("appends known stages once and ignores other requests and internal names", () => {
    let state = startRefineProgress("r1", "d1", 0);
    state = applyRefineStage(state, "r1", "context_preparation");
    state = applyRefineStage(state, "r1", "context_preparation");
    state = applyRefineStage(state, "r1", "generation");
    state = applyRefineStage(state, "other", "validation");
    state = applyRefineStage(state, "r1", "partner_stream");
    expect(state.stages).toEqual(["context_preparation", "generation"]);
  });
  it("maps backend stages to locale keys", () => {
    expect(refineStageKey("routing")).toBe("partner.stageRouting");
    expect(refineStageKey("nope")).toBeNull();
  });
  it("recognises cancellation", () => {
    expect(isCancelledError("AI request was cancelled by user")).toBe(true);
    expect(isCancelledError("timeout")).toBe(false);
  });
});
