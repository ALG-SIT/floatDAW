import { describe, expect, it } from "vitest";
import { formatBpm, planImport, type ImportFileInfo, type ImportTempoOffer } from "./fileImport";

function offer(bpm: number, extra: Partial<ImportTempoOffer> = {}): ImportTempoOffer {
  return {
    bpm, numerator: null, denominator: null, later_tempo_changes: 0, later_meter_changes: 0,
    source: "acid_chunk", matches_project: false, ...extra,
  };
}

function file(name: string, kind: ImportFileInfo["kind"], extra: Partial<ImportFileInfo> = {}): ImportFileInfo {
  return {
    path: `/in/${name}`, file_name: name, kind, tempo: null,
    midi_parts: kind === "midi" ? [{ name: "Lead", note_count: 4, percussion: false }] : [], error: null, ...extra,
  };
}

describe("planImport", () => {
  it("puts only the first audio file on the drop track and the rest on new tracks", () => {
    const plan = planImport(
      [file("kick.wav", "audio"), file("snare.wav", "audio"), file("hat.wav", "audio")],
      { trackId: "drums", kind: "audio" },
    );
    expect(plan.steps.map((step) => step.trackId)).toEqual(["drums", null, null]);
    expect(plan.skipped).toEqual([]);
  });

  it("puts a single-part MIDI file on a MIDI track but a multi-part file on new tracks", () => {
    const multi = file("song.mid", "midi", { midi_parts: [
      { name: "Piano", note_count: 3, percussion: false },
      { name: "Drums", note_count: 9, percussion: true },
    ] });
    expect(planImport([multi], { trackId: "keys", kind: "midi" }).steps[0].trackId).toBeNull();
    expect(planImport([file("lead.mid", "midi")], { trackId: "keys", kind: "midi" }).steps[0].trackId).toBe("keys");
    // Audio never lands on a MIDI track and MIDI never on an audio track.
    const mixed = planImport([file("lead.mid", "midi"), file("vox.wav", "audio")], { trackId: "vox", kind: "audio" });
    expect(mixed.steps.map((step) => [step.kind, step.trackId])).toEqual([["midi", null], ["audio", "vox"]]);
  });

  it("skips unsupported and unreadable files with their reason", () => {
    const plan = planImport(
      [file("notes.txt", "unsupported"), file("broken.mid", "midi", { error: "the MIDI file is truncated or corrupt" }), file("ok.wav", "audio")],
      null,
    );
    expect(plan.steps.map((step) => step.fileName)).toEqual(["ok.wav"]);
    expect(plan.skipped).toEqual([
      { fileName: "notes.txt", reason: null },
      { fileName: "broken.mid", reason: "the MIDI file is truncated or corrupt" },
    ]);
  });

  it("offers each distinct tempo that differs from the project once", () => {
    const plan = planImport([
      file("a_120bpm.wav", "audio", { tempo: offer(120, { source: "file_name" }) }),
      file("b.wav", "audio", { tempo: offer(120) }),
      file("c.wav", "audio", { tempo: offer(90, { matches_project: true }) }),
      file("d.wav", "audio", { tempo: offer(128, { numerator: 3, denominator: 4 }) }),
      file("song.mid", "midi", { tempo: offer(120, { source: "midi_file", later_tempo_changes: 2 }) }),
    ], null);
    expect(plan.tempoChoices.map((choice) => choice.fileName)).toEqual(["a_120bpm.wav", "d.wav", "song.mid"]);
  });

  it("does not ask when every declared tempo already matches", () => {
    const plan = planImport([file("a.wav", "audio", { tempo: offer(120, { matches_project: true }) })], null);
    expect(plan.tempoChoices).toEqual([]);
  });
});

describe("formatBpm", () => {
  it("drops trailing zeros and keeps three decimals at most", () => {
    expect(formatBpm(120)).toBe("120");
    expect(formatBpm(98.5)).toBe("98.5");
    expect(formatBpm(133.33333)).toBe("133.333");
  });
});
