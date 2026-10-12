import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopState, HistoryEntry, MidiNote } from "./types";

/** A signal emitted only after an AI-authored project revision is projected. */
export interface MagicCommitSignal {
  runId: string;
  revision: number;
  clipIds: string[];
  trackIds: string[];
  midiClipIds: string[];
  midiNoteIds: Record<string, string[]>;
  emittedAtMs: number;
}

export const MAGIC_STAGGER_STEP_MS = 28;
export const MAGIC_MAX_STAGGERED_ITEMS = 12;
export const MAGIC_MAX_CHIME_NOTES = 8;
const MAGIC_LIFETIME_MS = 900;
const isUndoRedoAction = (actionId: string) => /(?:^|[._-])(undo|redo)(?:$|[._-])/i.test(actionId);

export function selectMagicChimeNotes(signal: MagicCommitSignal, blocked: boolean): string[] {
  return blocked ? [] : Object.values(signal.midiNoteIds).flat().slice(0, MAGIC_MAX_CHIME_NOTES);
}

/** Blocks chimes during either DAW transport work or independent file-preview playback. */
export function isPartnerMagicAudioBusy(transportBusy: boolean, previewPlaying: boolean): boolean {
  return transportBusy || previewPlaying;
}

/** Cancels every scheduled chime and active oscillator when sound becomes unsafe or disabled. */
export function cancelMagicSound<T extends { stop: () => void; disconnect: () => void }>(
  timers: number[],
  oscillators: Set<T>,
  context: { state: string; suspend: () => Promise<void> } | null,
  clearTimer: (timer: number) => void,
): void {
  for (const timer of timers.splice(0)) clearTimer(timer);
  for (const oscillator of oscillators) {
    try { oscillator.stop(); } catch { /* The oscillator may already have ended. */ }
    oscillator.disconnect();
  }
  oscillators.clear();
  if (context?.state === "running") void context.suspend().catch(() => undefined);
}

/**
 * Stops pending and sounding chimes when playback starts. The AudioContext is
 * deliberately left running: suspending it here would be undone only by a later
 * pointer or key event, silently disabling chimes after playback ends.
 */
export function cancelMagicPlaybackSound<T extends { stop: () => void; disconnect: () => void }>(
  timers: number[],
  oscillators: Set<T>,
  clearTimer: (timer: number) => void,
): void {
  cancelMagicSound(timers, oscillators, null, clearTimer);
}

/** Keeps entrances sparse, bounded, and deterministic for a given item order. */
export function createMagicStagger(itemIds: readonly string[], reducedMotion = false): Map<string, number> {
  if (reducedMotion) return new Map();
  return new Map(itemIds.slice(0, MAGIC_MAX_STAGGERED_ITEMS).map((id, index) => [id, index * MAGIC_STAGGER_STEP_MS]));
}

export function isMagicCommitReady(
  signal: MagicCommitSignal | null | undefined,
  currentRevision: number,
  lastRunId: string | null,
): signal is MagicCommitSignal {
  return Boolean(signal && signal.runId && signal.runId !== lastRunId && signal.revision > 0
    && currentRevision === signal.revision && Date.now() - signal.emittedAtMs <= MAGIC_LIFETIME_MS);
}

function record(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

export function midiNoteMagicId(note: { start: number; len: number; key: number; velocity: number; channel?: number }, ordinal: number): string {
  return `${note.start}-${note.len}-${note.key}-${note.velocity}-${note.channel ?? 0}:${ordinal}`;
}

function noteIdentity(note: unknown): string | null {
  const value = record(note);
  if (!value || typeof value.start !== "number" || typeof value.len !== "number" || typeof value.key !== "number" || typeof value.velocity !== "number") return null;
  return `${value.start}-${value.len}-${value.key}-${value.velocity}-${typeof value.channel === "number" ? value.channel : 0}`;
}

function notesFromDiffValue(diffValue: unknown): unknown[] | null {
  const value = record(diffValue);
  if (!value) return null;
  if (value.type === "notes") return Array.isArray(value.value) ? value.value : null;
  if (value.type !== "clip") return null;
  const clipState = record(value.value);
  const clip = record(clipState?.clip);
  const content = record(clip?.content);
  const midi = content?.type === "midi" ? record(content.value) : null;
  return Array.isArray(midi?.notes) ? midi.notes : null;
}

/**
 * Returns the source track of a mixer send diff. The Rust side emits
 * `DiffTarget::Project` with `DiffValue::SendRoute` (serde tag `send_route`),
 * and `SendRoute.source` is a transparent TrackId string.
 */
function sendRouteSourceTrack(diffValue: unknown): string | null {
  const value = record(diffValue);
  if (!value || value.type !== "send_route") return null;
  const route = record(value.value);
  return typeof route?.source === "string" && route.source ? route.source : null;
}

export function changedClipIds(entry: HistoryEntry, project: DesktopState): { clipIds: string[]; trackIds: string[]; midiClipIds: string[]; midiNoteIds: Record<string, string[]> } {
  const changed = new Set(entry.diff.changes.flatMap((change) =>
    change.target.type === "clip" && change.target.id ? [change.target.id] : [],
  ));
  const trackIds = [...new Set(entry.diff.changes.flatMap((change) => {
    if (change.target.type === "track" && change.target.id) return [change.target.id];
    if (change.target.type !== "project") return [];
    const source = sendRouteSourceTrack(change.after) ?? sendRouteSourceTrack(change.before);
    return source ? [source] : [];
  }))];
  const effectIds = new Set(entry.diff.changes.flatMap((change) =>
    change.target.type === "effect" && change.target.id ? [change.target.id] : [],
  ));
  for (const track of project.tracks) {
    if (track.effects.some((effect) => effectIds.has(effect.id))) trackIds.push(track.track_id);
  }
  const midiNoteIds: Record<string, string[]> = {};
  for (const change of entry.diff.changes) {
    if (change.target.type !== "clip" || !change.target.id) continue;
    const before = notesFromDiffValue(change.before);
    const after = notesFromDiffValue(change.after);
    if (!Array.isArray(after)) continue;
    const priorCounts = new Map<string, number>();
    if (Array.isArray(before)) for (const note of before) {
      const id = noteIdentity(note);
      if (id) priorCounts.set(id, (priorCounts.get(id) ?? 0) + 1);
    }
    const additions: string[] = [];
    const seen = new Map<string, number>();
    for (const note of after) {
      const id = noteIdentity(note);
      if (!id) continue;
      const ordinal = seen.get(id) ?? 0;
      seen.set(id, ordinal + 1);
      const remaining = priorCounts.get(id) ?? 0;
      if (remaining > 0) priorCounts.set(id, remaining - 1);
      else additions.push(`${id}:${ordinal}`);
    }
    // Without note IDs the diff cannot distinguish an edit from a delete+add pair.
    // Only animate additions when every prior note survives byte-for-byte in the new list.
    if ([...priorCounts.values()].some((count) => count > 0)) continue;
    if (additions.length) {
      midiNoteIds[change.target.id] = [...new Set([...(midiNoteIds[change.target.id] ?? []), ...additions])];
    }
  }
  const midiClipIds = new Set(project.tracks.flatMap((track) => track.clips
    .filter((clip) => clip.content.type === "midi" && changed.has(clip.clip_id))
    .map((clip) => clip.clip_id)));
  return { clipIds: [...changed], trackIds: [...new Set(trackIds)], midiClipIds: [...midiClipIds], midiNoteIds };
}

/**
 * Single source of run IDs for magic signals. Every CommandBus numbers history
 * from 1, so the ID must include the project path. Otherwise a project switch
 * without remount reproduces an ID the deduplicating hooks have already seen.
 * An ungrouped edit also carries its commit time, because reopening the same
 * project path restarts the history numbering as well.
 */
export function magicRunId(projectPath: string, entry: Pick<HistoryEntry, "history_entry_id" | "undo_group" | "timestamp">): string {
  return `${projectPath}::${entry.undo_group?.id ?? `ai@${entry.timestamp}`}:${entry.history_entry_id}`;
}

/** Derives a one-shot signal from a newly projected AI history entry. */
export function partnerMagicSignal(
  project: DesktopState,
  baseline: { projectPath: string; revision: number; historyCursor: number; snapshotId: string | null } | null,
): MagicCommitSignal | null {
  if (!baseline || baseline.projectPath !== project.project_path || project.revision <= baseline.revision) return null;
  const entries = [...project.history].sort((a, b) => a.history_entry_id - b.history_entry_id);
  const nextEntries = entries.filter((entry) => entry.history_entry_id > baseline.historyCursor);
  if (nextEntries.length === 0) return null;
  const omittedPrefix = nextEntries[0].history_entry_id > baseline.historyCursor + 1;
  if (!omittedPrefix && baseline.snapshotId !== null && nextEntries[0].base_snapshot_id !== baseline.snapshotId) return null;
  if (omittedPrefix && nextEntries.some((entry) => entry.actor.type !== "ai" || entry.source !== "ai" || entry.diff.changes.length === 0)) return null;
  let expectedSnapshot: string | null = null;
  let expectedHistoryId: number | null = null;
  for (const entry of nextEntries) {
    if (expectedHistoryId !== null && entry.history_entry_id !== expectedHistoryId + 1) return null;
    if (expectedSnapshot && entry.base_snapshot_id !== expectedSnapshot) return null;
    expectedSnapshot = entry.resulting_snapshot_id;
    expectedHistoryId = entry.history_entry_id;
  }
  // Project revisions and history snapshot IDs share the same monotonic value.
  // A removed/undone tail can leave an old AI entry at history's end after the
  // project revision has advanced; that stale entry must never animate again.
  if (expectedSnapshot !== String(project.revision)) return null;
  // A coalesced projection can contain AI work followed by a user edit/undo.
  // Only the final uninterrupted AI run may produce an arrival signal.
  let trailingStart = nextEntries.length;
  while (trailingStart > 0) {
    const entry = nextEntries[trailingStart - 1];
    if (entry.actor.type !== "ai" || entry.source !== "ai") break;
    trailingStart -= 1;
  }
  const trailingEntries = nextEntries.slice(trailingStart);
  if (trailingEntries.length === 0 || trailingEntries.some((entry) => isUndoRedoAction(entry.action_id))) return null;
  const relevantEntries = trailingEntries.filter((entry) => entry.base_snapshot_id !== entry.resulting_snapshot_id);
  if (relevantEntries.length === 0) return null;
  const latestAi = relevantEntries.at(-1)!;
  const { clipIds, trackIds, midiClipIds, midiNoteIds } = relevantEntries.reduce((all, entry) => {
    const current = changedClipIds(entry, project);
    all.clipIds.push(...current.clipIds);
    all.trackIds.push(...current.trackIds);
    all.midiClipIds.push(...current.midiClipIds);
    for (const [clipId, noteIds] of Object.entries(current.midiNoteIds)) all.midiNoteIds[clipId] = [...(all.midiNoteIds[clipId] ?? []), ...noteIds];
    return all;
  }, { clipIds: [] as string[], trackIds: [] as string[], midiClipIds: [] as string[], midiNoteIds: {} as Record<string, string[]> });
  const uniqueClipIds = [...new Set(clipIds)];
  const uniqueTrackIds = [...new Set(trackIds)];
  const uniqueMidiClipIds = [...new Set(midiClipIds)];
  const finalNotesByClip = new Map<string, MidiNote[]>();
  for (const track of project.tracks) for (const clip of track.clips) {
    if (clip.content.type === "midi") finalNotesByClip.set(clip.clip_id, clip.content.value.notes);
  }
  for (const [clipId, candidates] of Object.entries(midiNoteIds)) {
    const finalNotes = finalNotesByClip.get(clipId);
    if (!finalNotes) {
      delete midiNoteIds[clipId];
      continue;
    }
    const finalIds = new Set<string>();
    const ordinals = new Map<string, number>();
    for (const note of finalNotes) {
      const identity = noteIdentity(note);
      if (!identity) continue;
      const ordinal = ordinals.get(identity) ?? 0;
      ordinals.set(identity, ordinal + 1);
      finalIds.add(`${identity}:${ordinal}`);
    }
    // A later coalesced commit may edit or remove an earlier addition. Only
    // confirm candidate identities that still exist in the final projection.
    midiNoteIds[clipId] = [...new Set(candidates.filter((candidate) => finalIds.has(candidate)))];
    if (midiNoteIds[clipId].length === 0) delete midiNoteIds[clipId];
  }
  if (uniqueClipIds.length === 0 && uniqueTrackIds.length === 0) return null;
  return {
    runId: magicRunId(project.project_path, latestAi),
    revision: project.revision,
    clipIds: uniqueClipIds,
    trackIds: uniqueTrackIds,
    midiClipIds: uniqueMidiClipIds,
    midiNoteIds,
    emittedAtMs: Date.now(),
  };
}

export interface PartnerMagicBaseline {
  projectPath: string;
  revision: number;
  historyCursor: number;
  snapshotId: string;
}

/** Rebases snapshot continuity to the current revision while never lowering the history cursor. */
export function advanceMagicBaseline(project: DesktopState, previous: PartnerMagicBaseline | null): PartnerMagicBaseline {
  const projectPath = project.project_path;
  const cursor = Math.max(0, ...(project.history.map((entry) => entry.history_entry_id)));
  if (!previous || previous.projectPath !== projectPath) {
    return { projectPath, revision: project.revision, historyCursor: cursor, snapshotId: String(project.revision) };
  }
  return {
    projectPath,
    revision: project.revision,
    historyCursor: Math.max(previous.historyCursor, cursor),
    snapshotId: String(project.revision),
  };
}

/** Ignores initial load and emits only history entries created by AI commits. */
export function usePartnerMagic(project: DesktopState | null | undefined, transportBusy = false): {
  signal: MagicCommitSignal | null;
  soundEnabled: boolean;
  setSoundEnabled: (enabled: boolean) => void;
} {
  const baseline = useRef<PartnerMagicBaseline | null>(null);
  const [signal, setSignal] = useState<MagicCommitSignal | null>(null);
  const [soundEnabled, setSoundEnabledState] = useState(() => {
    if (typeof window === "undefined") return true;
    try { return window.localStorage.getItem("floatdaw.partnerMagicSound") !== "false"; }
    catch { return true; }
  });
  const setSoundEnabled = useCallback((enabled: boolean) => {
    setSoundEnabledState(enabled);
    try { window.localStorage.setItem("floatdaw.partnerMagicSound", String(enabled)); }
    catch { /* The preference remains active for this session. */ }
  }, []);
  const audioContext = useRef<AudioContext | null>(null);
  const activeOscillators = useRef(new Set<OscillatorNode>());
  const timers = useRef<number[]>([]);
  const lastSoundRunId = useRef<string | null>(null);
  const transportBusyRef = useRef(transportBusy);
  transportBusyRef.current = transportBusy;

  useEffect(() => {
    if (!project) {
      if (signal) {
        setSignal(null);
        cancelMagicPlaybackSound(timers.current, activeOscillators.current, (timer) => window.clearTimeout(timer));
      }
      return;
    }
    if (!baseline.current || baseline.current.projectPath !== project.project_path) {
      baseline.current = advanceMagicBaseline(project, baseline.current);
      setSignal(null);
      cancelMagicPlaybackSound(timers.current, activeOscillators.current, (timer) => window.clearTimeout(timer));
      return;
    }
    const previous = baseline.current;
    const next = partnerMagicSignal(project, previous);
    baseline.current = advanceMagicBaseline(project, previous);
    if (next) setSignal(next);
    else if (signal && signal.revision !== project.revision) {
      // A newer projected revision supersedes the one-shot arrival, regardless of its author.
      setSignal(null);
      cancelMagicPlaybackSound(timers.current, activeOscillators.current, (timer) => window.clearTimeout(timer));
    }
  }, [project, signal]);

  useEffect(() => {
    const unlock = () => {
      if (!audioContext.current) {
        const AudioContextConstructor = window.AudioContext;
        if (!AudioContextConstructor) return;
        audioContext.current = new AudioContextConstructor();
      }
      if (audioContext.current.state === "suspended") void audioContext.current.resume().catch(() => undefined);
    };
    document.addEventListener("pointerdown", unlock, { passive: true });
    document.addEventListener("keydown", unlock);
    return () => {
      document.removeEventListener("pointerdown", unlock);
      document.removeEventListener("keydown", unlock);
      const context = audioContext.current;
      cancelMagicSound(timers.current, activeOscillators.current, context, (timer) => window.clearTimeout(timer));
      audioContext.current = null;
      if (context && context.state !== "closed") void context.close().catch(() => undefined);
    };
  }, []);

  useEffect(() => {
    const stopSound = () => {
      cancelMagicPlaybackSound(timers.current, activeOscillators.current, (timer) => window.clearTimeout(timer));
    };
    // Hiding the page stops sound but keeps the context running. A suspended context
    // resumes only on a later pointer or key event, so autonomous AI commits would
    // silently lose their chime after the user returns.
    const onVisibilityChange = () => { if (document.hidden) stopSound(); };
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => document.removeEventListener("visibilitychange", onVisibilityChange);
  }, []);

  useEffect(() => {
    if (!signal || signal.runId === lastSoundRunId.current) return;
    lastSoundRunId.current = signal.runId;
    const context = audioContext.current;
    // Reduced motion only shortens movement (see createMagicStagger). Chimes follow the Partner sound toggle.
    const noteIds = selectMagicChimeNotes(signal, transportBusy || document.hidden);
    if (!soundEnabled || noteIds.length === 0 || !context || context.state !== "running") return;
    const playNote = (noteId: string) => {
      if (transportBusyRef.current || document.hidden || context.state !== "running") return;
      const suffix = noteId.split(":")[0];
      const key = Number(suffix.split("-")[2]);
      if (!Number.isFinite(key)) return;
      const oscillator = context.createOscillator();
      const envelope = context.createGain();
      const start = context.currentTime + 0.012;
      const frequency = 440 * 2 ** ((key - 69) / 12);
      oscillator.type = "sine";
      oscillator.frequency.setValueAtTime(frequency * 1.55, start);
      oscillator.frequency.exponentialRampToValueAtTime(frequency, start + 0.028);
      envelope.gain.setValueAtTime(0.0001, start);
      envelope.gain.exponentialRampToValueAtTime(0.024, start + 0.008);
      envelope.gain.exponentialRampToValueAtTime(0.0001, start + 0.105);
      oscillator.connect(envelope);
      envelope.connect(context.destination);
      activeOscillators.current.add(oscillator);
      oscillator.addEventListener("ended", () => {
        activeOscillators.current.delete(oscillator);
        oscillator.disconnect();
        envelope.disconnect();
      }, { once: true });
      oscillator.start(start);
      oscillator.stop(start + 0.11);
    };
    noteIds.forEach((noteId, index) => {
      timers.current.push(window.setTimeout(() => playNote(noteId), index * 58));
    });
    return () => {
      cancelMagicSound(timers.current, activeOscillators.current, null, (timer) => window.clearTimeout(timer));
    };
  }, [signal?.runId, transportBusy, soundEnabled]);

  useEffect(() => {
    if (!transportBusy) return;
    cancelMagicPlaybackSound(timers.current, activeOscillators.current, (timer) => window.clearTimeout(timer));
  }, [transportBusy]);

  return { signal, soundEnabled, setSoundEnabled };
}

/** Plays a short arrival only for a fresh AI commit after its project revision is visible. */
export function useMagicArrival(
  signal: MagicCommitSignal | null | undefined,
  currentRevision: number,
  targetClipId: string | null,
  itemIds: readonly string[],
  itemKind: "clip" | "track" = "clip",
): ReadonlyMap<string, number> {
  const [arrival, setArrival] = useState<{ runId: string; delays: Map<string, number> } | null>(null);
  const lastRunId = useRef<string | null>(null);

  useEffect(() => {
    if (!isMagicCommitReady(signal, currentRevision, lastRunId.current)) return;
    const allowedItems = itemKind === "track"
      ? signal.trackIds
      : targetClipId === null ? signal.clipIds : signal.midiNoteIds[targetClipId] ?? [];
    const eligibleItems = itemIds.filter((id) => allowedItems.includes(id));
    if (eligibleItems.length === 0) return;
    lastRunId.current = signal.runId;
    const reducedMotion = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
    setArrival({ runId: signal.runId, delays: createMagicStagger(eligibleItems, reducedMotion) });
  }, [signal, currentRevision, targetClipId, itemIds]);

  useEffect(() => {
    if (!arrival) return;
    const timeout = window.setTimeout(() => setArrival((current) => current?.runId === arrival.runId ? null : current), MAGIC_LIFETIME_MS);
    return () => window.clearTimeout(timeout);
  }, [arrival?.runId]);

  useEffect(() => {
    if (arrival && (!signal || signal.runId !== arrival.runId || signal.revision !== currentRevision)) setArrival(null);
  }, [arrival, signal, currentRevision]);

  if (!arrival || !signal || arrival.runId !== signal.runId || signal.revision !== currentRevision
    || Date.now() - signal.emittedAtMs > MAGIC_LIFETIME_MS) return new Map();
  return arrival.delays;
}
