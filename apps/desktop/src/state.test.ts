import { describe, expect, it } from "vitest";
import { initialUiState, reduceUiState } from "./state";

describe("reduceUiState", () => {
  it("applies draft and transport events without replacing project state", () => {
    const withDraft = reduceUiState(initialUiState, {
      type: "event",
      event: {
        type: "drafts_changed",
        drafts: [
          {
            draft_id: "draft",
            session_id: "session",
            label: "Add track",
            base_revision: 0,
      destructive: false,
      created_at_ms: 0,
      expires_at_ms: 1,
      status: "pending",
            execution_status: "preview_available",
            plan: [],
            scope_summary: "project",
            strength: 1,
            diff: {
              changes: [],
              impact: { affected_entities: 1, destructive_effects: 0 },
            },
          },
        ],
      },
    });
    const withTransport = reduceUiState(withDraft, {
      type: "event",
      event: {
        type: "transport",
        transport: {
          playing: true,
          position_sample: 48000,
          musical: { bar: 1, beat: 3, tick: 0 },
          loop_enabled: false,
          loop_start: 0,
          loop_end: 0,
          metronome_enabled: false,
          metronome_volume: 1.0,
        },
      },
    });

    expect(withTransport.drafts).toHaveLength(1);
    expect(withTransport.transport?.playing).toBe(true);
    expect(withTransport.project).toBeNull();
  });

  it("applies a transport command acknowledgement without reloading project state", () => {
    const transport = { playing: false, position_sample: 12, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 1.0 };
    const state = { project: null, drafts: [], transport, backend: null, busy: false, error: null };
    const next = reduceUiState(state, { type: "transport_ack", playing: true, positionSample: 12 });
    expect(next.transport?.playing).toBe(true);
    expect(next.busy).toBe(false);
  });
});
