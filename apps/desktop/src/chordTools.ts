/**
 * Batch builders for chord-track tools. Every tool produces an ordinary Command batch, so
 * the result goes through CommandBus validation, history and Undo like any other edit.
 */
import { detectChordProgression, detectKey, keyAt, sortedChords, voiceChords, type TimelineNote } from "./harmony";
import type { Batch, ChordEvent, ClipDetail, Harmony, HarmonyFollowMode, KeySignature, TrackDetail } from "./types";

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

/** Contiguous musical spans covered by the clips: overlapping or touching clips merge. */
export function clipsSpans(clips: ClipDetail[]): { start: number; end: number }[] {
  const spans = clips
    .filter(clip => clip.content.type === "midi" && clip.placement.type === "musical" && clip.extent.type === "musical")
    .map(clip => ({ start: clip.placement.start, end: clip.placement.start + (clip.extent.type === "musical" ? clip.extent.len : 0) }))
    .filter(span => span.end > span.start)
    .sort((a, b) => a.start - b.start);
  const merged: { start: number; end: number }[] = [];
  for (const span of spans) {
    const last = merged[merged.length - 1];
    if (last && span.start <= last.end) last.end = Math.max(last.end, span.end);
    else merged.push({ ...span });
  }
  return merged;
}

/**
 * Replaces the chord track with detected chords, one contiguous selected span at a time.
 * Chords between separate clips stay, and an existing chord that crosses a span edge
 * keeps the part outside the span. Spans with no detectable chord are left untouched.
 */
export function makeDetectChordsBatch(clips: ClipDetail[], harmony: Harmony | undefined, t: Translate, makeId: () => string = () => crypto.randomUUID()): Batch | null {
  const notes = clips.flatMap(timelineNotesOf);
  const commands: Batch["commands"] = [];
  let working: ChordEvent[] = sortedChords(harmony).map(chord => ({ ...chord }));
  for (const span of clipsSpans(clips)) {
    const detected = detectChordProgression(notes, span.start, span.end, undefined, makeId);
    if (detected.length === 0) continue;
    const next: ChordEvent[] = [];
    for (const chord of working) {
      const end = chord.start + chord.length;
      if (end <= span.start || chord.start >= span.end) { next.push(chord); continue; }
      // Shorten the original first so the tail copy never overlaps it.
      if (chord.start < span.start) {
        const head = { ...chord, length: span.start - chord.start };
        commands.push({ kind: "upsert_chord", payload: { chord: head } });
        next.push(head);
      }
      if (end > span.end) {
        const tail = chord.start < span.start
          ? { ...chord, id: makeId(), start: span.end, length: end - span.end }
          : { ...chord, start: span.end, length: end - span.end };
        commands.push({ kind: "upsert_chord", payload: { chord: tail } });
        next.push(tail);
      }
    }
    commands.push({ kind: "replace_chords", payload: { start: span.start, end: span.end, chords: detected } });
    working = [...next, ...detected];
  }
  return commands.length ? { label: t("chords.cmdDetect"), commands } : null;
}

/**
 * Sets the key in force at the start of the selection. A key that starts exactly there is
 * updated; otherwise a key change is added at the selection start, so keys elsewhere in
 * the song (including the first one) stay as they are.
 */
export function makeDetectKeyBatch(clips: ClipDetail[], harmony: Harmony | undefined, t: Translate, makeId: () => string = () => crypto.randomUUID()): Batch | null {
  const span = clipsSpan(clips);
  const detected = detectKey(clips.flatMap(timelineNotesOf));
  if (!span || !detected) return null;
  const current = keyAt(harmony, span.start);
  const key: KeySignature = !current
    // No key before the selection: the detected key becomes the song's first key.
    ? { id: makeId(), position: (harmony?.key_signatures.length ?? 0) === 0 ? 0 : span.start, ...detected }
    : current.position === span.start
      ? { ...current, ...detected }
      : { id: makeId(), position: span.start, ...detected };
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

/**
 * 1つのコードを、その長さのMIDIリージョンにする（コードのドラッグ先のMIDIトラックへ）。
 * 全コード変換と同じ voiceChords を単一コードで使い、元のコードは変えない。
 * MIDIトラック以外・長さ0のコードでは null。
 */
export function makeChordToMidiClipBatch(
  chord: ChordEvent,
  target: TrackDetail | null,
  t: Translate,
  makeId: () => string = () => crypto.randomUUID(),
): Batch | null {
  if (!target || target.kind !== "midi" || chord.length <= 0) return null;
  const batch = makeChordsToMidiBatch({ key_signatures: [], chords: [chord] }, target, "", t, makeId);
  return batch && { ...batch, label: t("fbChords.cmdChordToMidi") };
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
