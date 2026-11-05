import { useEffect, useRef, useState, type FocusEvent } from "react";
import type { Command, TempoChange } from "../types";

export type TempoEditCommand = Extract<Command, { kind: "set_tempo" | "set_tempo_change_bpm" }>;

export interface TempoAtSample {
  bpm: number;
  /** The tempo-map segment whose value applies, or null for the project tempo. */
  segment: TempoChange | null;
}

/** Finds the last tempo segment whose sample anchor is at or before the playhead. */
export function tempoAtSample(
  tempoBpm: number,
  tempoChanges: readonly TempoChange[],
  playheadSample: number,
): TempoAtSample {
  let segment: TempoChange | null = null;
  const sample = Math.max(0, playheadSample);
  for (const change of tempoChanges) {
    if (change.start_sample <= sample && (!segment || change.start_sample >= segment.start_sample)) {
      segment = change;
    }
  }
  return { bpm: segment?.bpm ?? tempoBpm, segment };
}

/** Builds the existing project-tempo or tempo-segment command for an edit. */
export function tempoEditCommandAtSample(
  tempoBpm: number,
  tempoChanges: readonly TempoChange[],
  playheadSample: number,
  bpm: number,
): TempoEditCommand {
  const { segment } = tempoAtSample(tempoBpm, tempoChanges, playheadSample);
  return tempoEditCommandForSegment(segment, bpm);
}

export function tempoEditCommandForSegment(
  segment: TempoChange | null,
  bpm: number,
): TempoEditCommand {
  if (!segment || segment.start_beat === 0) {
    return { kind: "set_tempo", payload: { bpm, at: null } };
  }
  return { kind: "set_tempo_change_bpm", payload: { id: segment.id, bpm } };
}

export interface TransportTempoInputProps {
  tempoBpm: number;
  tempoChanges: readonly TempoChange[];
  playheadSample: number;
  busy?: boolean;
  label: string;
  onCommit: (command: TempoEditCommand) => void | boolean | Promise<boolean>;
  onInvalid?: () => void;
}

/** Displays the tempo at the playhead and edits the segment active on focus. */
export function TransportTempoInput({
  tempoBpm,
  tempoChanges,
  playheadSample,
  busy = false,
  label,
  onCommit,
  onInvalid,
}: TransportTempoInputProps) {
  const activeTempo = tempoAtSample(tempoBpm, tempoChanges, playheadSample);
  const [draft, setDraft] = useState(String(activeTempo.bpm));
  const focusedRef = useRef(false);
  const focusSnapshot = useRef<TempoAtSample | null>(null);
  const cancelFocusRef = useRef(false);
  const editGenerationRef = useRef(0);
  const authoritativeBpmRef = useRef(activeTempo.bpm);
  authoritativeBpmRef.current = activeTempo.bpm;

  useEffect(() => {
    if (!focusedRef.current) setDraft(String(activeTempo.bpm));
  }, [activeTempo.bpm]);

  const finishEdit = (event: FocusEvent<HTMLInputElement>) => {
    const snapshot = focusSnapshot.current ?? activeTempo;
    focusSnapshot.current = null;
    focusedRef.current = false;
    if (cancelFocusRef.current) {
      cancelFocusRef.current = false;
      setDraft(String(activeTempo.bpm));
      return;
    }
    const bpm = Number(event.currentTarget.value);
    if (!Number.isFinite(bpm) || bpm < 20 || bpm > 400) {
      setDraft(String(activeTempo.bpm));
      onInvalid?.();
      return;
    }
    if (bpm === snapshot.bpm) {
      setDraft(String(activeTempo.bpm));
      return;
    }
    const command = tempoEditCommandForSegment(snapshot.segment, bpm);
    const generation = ++editGenerationRef.current;
    const restoreTempo = () => {
      // A later focus owns its draft, even if it was subsequently cancelled.
      if (generation === editGenerationRef.current) {
        setDraft(String(authoritativeBpmRef.current));
      }
    };
    const result = onCommit(command);
    if (typeof result === "object" && result !== null && "then" in result) {
      void Promise.resolve(result).then((applied) => {
        if (!applied) restoreTempo();
      }).catch(restoreTempo);
    } else if (result === false) {
      restoreTempo();
      return;
    }
    setDraft(String(bpm));
  };

  return (
    <input
      type="number"
      min="20"
      max="400"
      step="0.1"
      aria-label={label}
      value={draft}
      disabled={busy}
      onFocus={() => {
        editGenerationRef.current += 1;
        focusSnapshot.current = activeTempo;
        cancelFocusRef.current = false;
        focusedRef.current = true;
      }}
      onChange={(event) => setDraft(event.currentTarget.value)}
      onBlur={finishEdit}
      onKeyDown={(event) => {
        if (event.key === "Enter") event.currentTarget.blur();
        if (event.key === "Escape") {
          event.preventDefault();
          cancelFocusRef.current = true;
          event.currentTarget.blur();
        }
      }}
    />
  );
}
