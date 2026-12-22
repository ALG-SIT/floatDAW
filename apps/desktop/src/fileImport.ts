/**
 * Planning for multi-file imports (drag-and-drop and the file picker).
 *
 * The backend classifies each file and reads the tempo it declares (`inspect_import_files`);
 * this module decides, without side effects, which track each file goes to and which tempo
 * offers are worth asking the user about. `App.tsx` runs the resulting plan.
 */

/** Matches `ImportFileKind` in `crates/float-runtime/src/facade/file_import.rs`. */
export type ImportFileKind = "audio" | "midi" | "unsupported";

/** Matches `ImportTempoSource`. */
export type ImportTempoSource = "acid_chunk" | "apple_loop" | "tag" | "file_name" | "midi_file";

/** Matches `ImportTempoOffer`. */
export type ImportTempoOffer = {
  bpm: number;
  numerator: number | null;
  denominator: number | null;
  later_tempo_changes: number;
  later_meter_changes: number;
  source: ImportTempoSource;
  matches_project: boolean;
};

/** Matches `MidiPartSummary`. */
export type MidiPartSummary = { name: string; note_count: number; percussion: boolean };

/** Matches `ImportFileInfo`. */
export type ImportFileInfo = {
  path: string;
  file_name: string;
  kind: ImportFileKind;
  tempo: ImportTempoOffer | null;
  midi_parts: MidiPartSummary[];
  error: string | null;
};

/** Matches `ImportTempoApplied`; the commit itself is only refreshed, not read. */
export type ImportTempoApplied = { commit: unknown | null; anchor_sample: number };

/** One file to import and where it goes. `trackId: null` creates new track(s). */
export type ImportStep = { path: string; fileName: string; kind: "audio" | "midi"; trackId: string | null };

/** A tempo the user may adopt, with the file it came from. */
export type TempoChoice = { path: string; fileName: string; offer: ImportTempoOffer };

export type ImportPlan = {
  steps: ImportStep[];
  /** Files that cannot be imported, with the reason when the backend gave one. */
  skipped: Array<{ fileName: string; reason: string | null }>;
  /** Distinct tempos that differ from the project, in file order. Empty means do not ask. */
  tempoChoices: TempoChoice[];
};

/** The track under the drop point, if any. */
export type DropTrack = { trackId: string; kind: string } | null;

/**
 * Builds the import plan.
 *
 * Several files dropped together become stems: they all start at the drop position, each on
 * its own track, so none overlaps another. Only the first file of the matching kind goes onto
 * the track under the pointer; a MIDI file goes there only when it holds a single part.
 */
export function planImport(files: ImportFileInfo[], dropTrack: DropTrack): ImportPlan {
  const steps: ImportStep[] = [];
  const skipped: ImportPlan["skipped"] = [];
  const tempoChoices: TempoChoice[] = [];
  let targetUsed = false;

  for (const file of files) {
    if (file.kind === "unsupported" || file.error) {
      skipped.push({ fileName: file.file_name, reason: file.error });
      continue;
    }
    let trackId: string | null = null;
    if (!targetUsed && dropTrack) {
      const fitsAudio = file.kind === "audio" && dropTrack.kind === "audio";
      const fitsMidi = file.kind === "midi" && dropTrack.kind === "midi" && file.midi_parts.length === 1;
      if (fitsAudio || fitsMidi) {
        trackId = dropTrack.trackId;
        targetUsed = true;
      }
    }
    steps.push({ path: file.path, fileName: file.file_name, kind: file.kind, trackId });

    const offer = file.tempo;
    if (offer && !offer.matches_project && !tempoChoices.some((choice) => sameTempo(choice.offer, offer))) {
      tempoChoices.push({ path: file.path, fileName: file.file_name, offer });
    }
  }
  return { steps, skipped, tempoChoices };
}

function sameTempo(a: ImportTempoOffer, b: ImportTempoOffer): boolean {
  return (
    Math.abs(a.bpm - b.bpm) < 0.005 &&
    a.numerator === b.numerator &&
    a.denominator === b.denominator &&
    a.later_tempo_changes === 0 &&
    b.later_tempo_changes === 0 &&
    a.later_meter_changes === 0 &&
    b.later_meter_changes === 0
  );
}

/** Formats a BPM without trailing zeros: 120, 98.5, 133.333. */
export function formatBpm(bpm: number): string {
  return String(Math.round(bpm * 1000) / 1000);
}
