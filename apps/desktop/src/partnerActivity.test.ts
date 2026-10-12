import { describe, expect, it } from "vitest";
import { applyPartnerProgress, emptyActivity, finalizeActivity, latestAnnouncement, type PartnerActivity, type PartnerProgressPayload } from "./partnerActivity";

const R = "req-1";
const run = (events: Array<Omit<PartnerProgressPayload, "request_id"> & { request_id?: string }>): PartnerActivity =>
  events.reduce((state, event) => applyPartnerProgress(state, { request_id: R, ...event }), emptyActivity(R));

describe("applyPartnerProgress", () => {
  it("shows nothing for internal stages", () => {
    const state = run([{ stage: "routing" }, { stage: "context_preparation" }, { stage: "partner_skills" }, { stage: "partner_turn_started", turn: 1 }]);
    expect(state.entries).toEqual([]);
  });

  it("streams narration, then keeps finished steps while later ones run, in order", () => {
    const state = run([
      { stage: "partner_turn_started", turn: 1 },
      { stage: "partner_stream", turn: 1, kind: "text", delta: "ミックスを" },
      { stage: "partner_stream", turn: 1, kind: "text", delta: "測定します。" },
      { stage: "partner_turn_finished", turn: 1, keep_text: true },
      { stage: "partner_tool:measure_mix", step_id: "s1", tool: "measure_mix" },
      { stage: "partner_tool_finished", step_id: "s1", tool: "measure_mix", ok: true },
      { stage: "partner_tool:set_track_mix", step_id: "s2", tool: "set_track_mix" },
    ]);
    expect(state.entries.map((e) => e.kind)).toEqual(["narration", "step", "step"]);
    expect(state.entries[0]).toMatchObject({ text: "ミックスを測定します。", streaming: false });
    expect(state.entries[1]).toMatchObject({ tool: "measure_mix", status: "ok" });
    expect(state.entries[2]).toMatchObject({ tool: "set_track_mix", status: "running" });
  });

  it("marks narration as streaming while deltas arrive", () => {
    const state = run([{ stage: "partner_stream", turn: 1, kind: "text", delta: "a" }]);
    expect(state.entries[0]).toMatchObject({ kind: "narration", streaming: true });
  });

  it("discards narration of a turn finished with keep_text=false but keeps thinking", () => {
    const state = run([
      { stage: "partner_stream", turn: 2, kind: "thinking", delta: "考え中" },
      { stage: "partner_stream", turn: 2, kind: "text", delta: "最終回答" },
      { stage: "partner_turn_finished", turn: 2, keep_text: false },
    ]);
    expect(state.entries).toHaveLength(1);
    expect(state.entries[0]).toMatchObject({ kind: "thinking", text: "考え中", streaming: false });
  });

  it("keeps thinking per turn and streams into the matching turn", () => {
    const state = run([
      { stage: "partner_stream", turn: 1, kind: "thinking", delta: "a" },
      { stage: "partner_turn_finished", turn: 1, keep_text: true },
      { stage: "partner_stream", turn: 2, kind: "thinking", delta: "b" },
    ]);
    expect(state.entries.map((e) => e.kind === "thinking" && [e.turn, e.text, e.streaming])).toEqual([[1, "a", false], [2, "b", true]]);
  });

  it("records a failed tool without removing it", () => {
    const state = run([
      { stage: "partner_tool:measure_mix", step_id: "s1", tool: "measure_mix" },
      { stage: "partner_tool_finished", step_id: "s1", tool: "measure_mix", ok: false },
    ]);
    expect(state.entries).toMatchObject([{ kind: "step", status: "failed" }]);
  });

  it("pairs a finish event without step_id with the latest running step of that tool", () => {
    const state = run([
      { stage: "partner_tool:read_notes" },
      { stage: "partner_tool_finished", tool: "read_notes", ok: true },
    ]);
    expect(state.entries).toMatchObject([{ status: "ok" }]);
  });

  it("does not duplicate a step that is announced twice", () => {
    const state = run([
      { stage: "partner_tool:measure_mix", step_id: "s1", tool: "measure_mix" },
      { stage: "partner_tool:measure_mix", step_id: "s1", tool: "measure_mix" },
    ]);
    expect(state.entries).toHaveLength(1);
  });

  it("completes verifying and settling phases when the next thing happens, and records them", () => {
    const state = run([
      { stage: "partner_verifying" },
      { stage: "partner_verifying" },
      { stage: "partner_settling" },
    ]);
    expect(state.entries).toMatchObject([
      { kind: "phase", phase: "verifying", status: "ok" },
      { kind: "phase", phase: "settling", status: "running" },
    ]);
  });

  it("ignores events of another request", () => {
    const state = applyPartnerProgress(emptyActivity(R), { request_id: "old", stage: "partner_tool:measure_mix", step_id: "x", tool: "measure_mix" });
    expect(state.entries).toEqual([]);
  });

  it("finalizeActivity stops anything still running", () => {
    const state = finalizeActivity(run([
      { stage: "partner_stream", turn: 1, kind: "text", delta: "x" },
      { stage: "partner_tool:measure_mix", step_id: "s1", tool: "measure_mix" },
    ]));
    expect(state?.entries).toMatchObject([{ streaming: false }, { status: "failed" }]);
    expect(finalizeActivity(undefined)).toBeUndefined();
  });

  it("announces only steps and phases, never streamed text", () => {
    const state = run([
      { stage: "partner_tool:measure_mix", step_id: "s1", tool: "measure_mix" },
      { stage: "partner_stream", turn: 1, kind: "text", delta: "x" },
    ]);
    expect(latestAnnouncement(state.entries)?.entry).toMatchObject({ kind: "step" });
  });
});
