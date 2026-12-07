import { describe, expect, it } from "vitest";
import { buildMidiExportArgs, midiExportErrorKey } from "./midiExport";
import type { MidiExportArgs } from "./types";

const options = { outputPath: "/scratch/a.mid", rangeKind: "loop", overwrite: false, includeMuted: false } satisfies Omit<MidiExportArgs, "trackIds">;
const tracks = [
  { track_id: "a", kind: "midi", mute: false },
  { track_id: "b", kind: "midi", mute: true },
  { track_id: "c", kind: "audio", mute: false },
] as const;

describe("MIDI export selection", () => {
  it("sends only selected eligible MIDI tracks and does not replace an empty selection with all tracks", () => {
    expect(buildMidiExportArgs(tracks, new Set(["a", "b", "c", "removed"]), options)).toEqual({ ...options, trackIds: ["a"] });
    expect(buildMidiExportArgs(tracks, new Set(["a", "b"]), { ...options, includeMuted: true }).trackIds).toEqual(["a", "b"]);
    expect(buildMidiExportArgs(tracks, new Set(), options).trackIds).toEqual([]);
  });
  it("explains that an unsupported destination needs the save dialog", () => {
    expect(midiExportErrorKey("output_location_unsupported")).toBe("midiExport.unsupportedLocation");
  });
  it("exposes only known error codes to localization", () => {
    expect(midiExportErrorKey(new Error("output_exists"))).toBe("midiExport.exists");
    expect(midiExportErrorKey("/private/path: output_exists")).toBe("midiExport.failed");
  });
});
