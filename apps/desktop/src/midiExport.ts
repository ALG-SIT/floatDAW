import type { MidiExportArgs, TrackDetail } from "./types";

export type MidiExportSelection = Pick<TrackDetail, "track_id" | "kind" | "mute">;

export function buildMidiExportArgs(
  tracks: readonly MidiExportSelection[], selected: ReadonlySet<string>,
  options: Omit<MidiExportArgs, "trackIds">,
): MidiExportArgs {
  return {
    ...options,
    trackIds: tracks.filter(track => track.kind === "midi" && selected.has(track.track_id)
      && (options.includeMuted || !track.mute)).map(track => track.track_id),
  };
}

export function midiExportErrorKey(error: unknown) {
  const code = error instanceof Error ? error.message : error;
  switch (code) {
    case "output_exists": return "midiExport.exists";
    case "output_location_unsupported": return "midiExport.unsupportedLocation";
    case "nothing_to_export": return "midiExport.noNotes";
    case "invalid_track_ids": return "midiExport.invalidTracks";
    case "invalid_midi_range": return "midiExport.invalidRange";
    case "invalid_midi_output_path": return "midiExport.invalidPath";
    case "midi_encoding_failed": return "midiExport.encodingFailed";
    default: return "midiExport.failed";
  }
}
