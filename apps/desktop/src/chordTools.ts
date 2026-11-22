/**
 * Batch builders for chord-track tools. Every tool produces an ordinary Command batch, so
 * the result goes through CommandBus validation, history and Undo like any other edit.
 */
import { detectChordProgression, detectKey, sortedChords, voiceChords, type TimelineNote } from "./harmony";
import type { Batch, ClipDetail, Harmony, HarmonyFollowMode, KeySignature, TrackDetail } from "./types";

import type { MessageKey } from "./locales/en";

type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;

/** Default instrument for a track created from the chord track. */
export const CHORD_TRACK_INSTRUMENT = "builtin:float.piano";

/** Notes of a musical MIDI clip, mapped onto the absolute project timeline. */
export function timelineNotesOf(clip: ClipDetail): TimelineNote[] {
  if (clip.content.type !== "midi" || clip.placement.type !== "musical") return [];
  const { notes, local_start: localStart, local_len: localLen } = clip.content.value;
  const origin = clip.placement.start - localStart;
  return notes
    .filter(note => note.start + note.len > localStart && note.start < localStart + localLen)
    .map(note => ({ start: origin + note.start, len: note.len, key: note.key }));
}

/** Musical span `[start, end)` covered by a set of MIDI clips, or null. */
export function clipsSpan(clips: ClipDetail[]): { start: number; end: number } | null {
  let start = Infinity;
  let end = -Infinity;
  for (const clip of clips) {
    if (clip.content.type !== "midi" || clip.placement.type !== "musical" || clip.extent.type !== "musical") continue;
    start = Math.min(start, clip.placement.start);
    end = Math.max(end, clip.placement.start + clip.extent.len);
  }
  return Number.isFinite(start) && end > start ? { start, end } : null;
}

/** Replaces the chord track over the selected clips' span with detected chords. */
export function makeDetectChordsBatch(clips: ClipDetail[], t: Translate, makeId?: () => string): Batch | null {
  const span = clipsSpan(clips);
  if (!span) return null;
  const notes = clips.flatMap(timelineNotesOf);
  const chords = detectChordProgression(notes, span.start, span.end, undefined, makeId);
  if (chords.length === 0) return null;
  return { label: t("chords.cmdDetect"), commands: [{ kind: "replace_chords", payload: { start: span.start, end: span.end, chords } }] };
}

/** Sets (or replaces) the key in force at the start of the selection. */
export function makeDetectKeyBatch(clips: ClipDetail[], harmony: Harmony | undefined, t: Translate, makeId: () => string = () => crypto.randomUUID()): Batch | null {
  const detected = detectKey(clips.flatMap(timelineNotesOf));
  if (!detected) return null;
  const keys = [...(harmony?.key_signatures ?? [])].sort((a, b) => a.position - b.position);
  // A song's first key starts at 0; reuse the existing first key rather than stacking keys.
  const existing = keys[0];
  const key: KeySignature = existing ? { ...existing, ...detected } : { id: makeId(), position: 0, ...detected };
  return { label: t("chords.cmdDetectKey"), commands: [{ kind: "upsert_key_signature", payload: { key } }] };
}

/**
 * Renders the chord track into one MIDI clip with voice-led voicings. With no target
 * track, a new MIDI track with the built-in piano is created in the same batch.
 */
export function makeChordsToMidiBatch(
  harmony: Harmony | undefined,
  target: TrackDetail | null,
  trackName: string,
  t: Translate,
  makeId: () => string = () => crypto.randomUUID(),
): Batch | null {
  const chords = sortedChords(harmony);
  if (chords.length === 0) return null;
  const start = chords[0].start;
  const end = Math.max(...chords.map(chord => chord.start + chord.length));
  const notes = voiceChords(chords).map(note => ({ ...note, start: note.start - start }));
  const commands: Batch["commands"] = [];
  let trackId = target?.track_id;
  if (!trackId) {
    trackId = makeId();
    commands.push({ kind: "add_track", payload: { id: trackId, kind: "midi", name: trackName } });
    commands.push({ kind: "insert_effect", payload: { track: trackId, instance: makeId(), plugin_id: CHORD_TRACK_INSTRUMENT, at: 0 } });
  }
  commands.push({
    kind: "add_clip",
    payload: {
      track: trackId,
      clip: makeId(),
      placement: { type: "musical", start },
      extent: { type: "musical", len: end - start },
      content: { type: "midi", value: { notes, events: [], local_start: 0, local_len: end - start } },
    },
  });
  return { label: t("chords.cmdToMidi"), commands };
}

/** Conforms every note of the given MIDI clips to the project harmony. */
export function makeConformBatch(clips: ClipDetail[], mode: HarmonyFollowMode, t: Translate): Batch | null {
  const commands: Batch["commands"] = clips
    .filter(clip => clip.content.type === "midi" && clip.content.value.notes.length > 0)
    .map(clip => ({
      kind: "conform_notes" as const,
      payload: { clip_id: clip.clip_id, note_ids: clip.content.type === "midi" ? clip.content.value.notes : [], mode },
    }));
  return commands.length ? { label: t("chords.cmdConform"), commands } : null;
}
