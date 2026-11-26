import { useEffect, useRef, useState } from "react";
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
  const [editing, setEditing] = useState(false);
  const edit = useRef<TempoAtSample | null>(null);
  const drag = useRef<{ id: number; y: number; tempo: TempoAtSample; bpm: number; moved: boolean } | null>(null);
  const editGenerationRef = useRef(0);
  const authoritativeBpmRef = useRef(activeTempo.bpm);
  authoritativeBpmRef.current = activeTempo.bpm;

  useEffect(() => {
    if (!edit.current && !drag.current) setDraft(String(activeTempo.bpm));
  }, [activeTempo.bpm]);

  const reset = () => setDraft(String(authoritativeBpmRef.current));
  const commit = (snapshot: TempoAtSample, bpm: number) => {
    if (!Number.isFinite(bpm) || bpm < 20 || bpm > 400) {
      reset();
      onInvalid?.();
      return;
    }
    if (bpm === snapshot.bpm) {
      reset();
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

  const beginEdit = (input: HTMLInputElement) => {
    if (busy || edit.current) return;
    editGenerationRef.current++;
    edit.current = activeTempo;
    setEditing(true);
    input.select();
  };

  const finishEdit = (value?: string) => {
    const snapshot = edit.current;
    if (!snapshot) return;
    edit.current = null;
    setEditing(false);
    if (value === undefined || busy) reset();
    else commit(snapshot, /^\d+(?:[.,]\d*)?$/.test(value.trim()) ? Number(value.replace(",", ".")) : NaN);
  };

  const cancelDrag = (id: number) => {
    if (drag.current?.id !== id) return;
    drag.current = null;
    reset();
  };

  return (
    <input
      type="text"
      inputMode="decimal"
      aria-label={label}
      aria-keyshortcuts="Enter F2"
      value={draft}
      readOnly={!editing}
      disabled={busy}
      onDoubleClick={event => beginEdit(event.currentTarget)}
      onChange={event => setDraft(event.currentTarget.value)}
      onBlur={event => finishEdit(event.currentTarget.value)}
      onKeyDown={event => {
        if (event.nativeEvent.isComposing) return;
        if (event.key === "Enter" || event.key === "F2") {
          event.preventDefault();
          if (edit.current) finishEdit(event.currentTarget.value);
          else beginEdit(event.currentTarget);
        } else if (event.key === "Escape" && (edit.current || drag.current)) {
          event.preventDefault();
          if (drag.current) cancelDrag(drag.current.id);
          finishEdit();
        }
      }}
      onPointerDown={event => {
        if (event.button !== 0 || edit.current || busy || drag.current) return;
        drag.current = { id: event.pointerId, y: event.clientY, tempo: activeTempo, bpm: activeTempo.bpm, moved: false };
        event.currentTarget.setPointerCapture(event.pointerId);
      }}
      onPointerMove={event => {
        const gesture = drag.current;
        if (!gesture || gesture.id !== event.pointerId) return;
        const delta = gesture.y - event.clientY;
        if (!gesture.moved && Math.abs(delta) < 3) return;
        if (!gesture.moved) editGenerationRef.current++;
        gesture.moved = true;
        gesture.bpm = Math.min(400, Math.max(20, Math.round((gesture.tempo.bpm + delta / 2) * 10) / 10));
        setDraft(String(gesture.bpm));
      }}
      onPointerUp={event => {
        const gesture = drag.current;
        if (!gesture || gesture.id !== event.pointerId) return;
        drag.current = null;
        if (gesture.moved && !busy) commit(gesture.tempo, gesture.bpm);
        else if (gesture.moved || gesture.tempo.bpm !== activeTempo.bpm) reset();
      }}
      onPointerCancel={event => cancelDrag(event.pointerId)}
      onLostPointerCapture={event => cancelDrag(event.pointerId)}
    />
  );
}
