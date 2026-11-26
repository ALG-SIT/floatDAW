import { describe, expect, it } from "vitest";
import { writeFileSync } from "node:fs";
import fixture from "../../../crates/float-core/tests/fixtures/retain_frontend_commands.json";
import { makeInsertOrReplaceInstrumentCommand, makeRemoveEffectsCommand, isDestructiveBatch } from "./App";
import type { TrackDetail } from "./types";

const uuid = (n: number) => `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;
const track: TrackDetail = {
  track_id: uuid(1), kind: "midi", name: "Retained FX", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: ["float.synth", "float.eq", "float.eq"].map((id, i) => ({
    id: uuid(10 + i), plugin_id: { backend: "built_in", id }, stable_slot_id: `original-${i}`,
    params: { [i === 0 ? "cutoff_hz" : "mid_gain_db"]: i === 0 ? 800 : i === 1 ? -3 : 5 },
    state_ref: { hash: `opaque-state-${i}` }, enabled: i !== 1, latency_samples: 17 + i,
  })),
  clips: [], automation: [], plugin_health: [],
};

describe("retained FX command bridge", () => {
  it("generates the actual UI deletion and instrument replacement batches for core replay", () => {
    const deletion = makeRemoveEffectsCommand(track.track_id, [uuid(11)], "Remove one EQ");
    const replacement = makeInsertOrReplaceInstrumentCommand(track, "builtin:float.synth", uuid(20), "Fresh synth", []);
    expect(isDestructiveBatch(deletion)).toBe(false);
    expect(isDestructiveBatch(replacement)).toBe(false);
    expect(replacement.commands).toHaveLength(2);
    expect(deletion.commands).toEqual([{ kind: "remove_effect", payload: { track: track.track_id, instance: uuid(11) } }]);
    expect(replacement.commands).toEqual([
      { kind: "remove_effect", payload: { track: track.track_id, instance: uuid(10) } },
      { kind: "insert_effect", payload: { track: track.track_id, instance: uuid(20), plugin_id: "builtin:float.synth", at: 0 } },
    ]);
    const output = { track, deletion, replacement };
    expect(output).toEqual(fixture);
    if (process.env.RETAIN_FRONTEND_FIXTURE) {
      writeFileSync(process.env.RETAIN_FRONTEND_FIXTURE, `${JSON.stringify(output, null, 2)}\n`);
    }
  });
  it("removes every explicitly classified old instrument and leaves duplicate FX alone", () => {
    const old = { ...track, effects: [track.effects[1], track.effects[0], { ...track.effects[0], id: uuid(21) }, track.effects[2]] };
    const batch = makeInsertOrReplaceInstrumentCommand(old, "builtin:float.synth", uuid(22), "Fresh", []);
    expect(batch.commands).toEqual([
      { kind: "remove_effect", payload: { track: track.track_id, instance: uuid(10) } },
      { kind: "remove_effect", payload: { track: track.track_id, instance: uuid(21) } },
      { kind: "insert_effect", payload: { track: track.track_id, instance: uuid(22), plugin_id: "builtin:float.synth", at: 1 } },
    ]);
  });
  it("inserts a first instrument without deleting any FX", () => {
    const batch = makeInsertOrReplaceInstrumentCommand({ ...track, effects: track.effects.slice(1) }, "builtin:float.synth", uuid(22), "Fresh", []);
    expect(batch.commands).toEqual([{ kind: "insert_effect", payload: { track: track.track_id, instance: uuid(22), plugin_id: "builtin:float.synth", at: 0 } }]);
    expect(isDestructiveBatch(batch)).toBe(false);
  });
});
