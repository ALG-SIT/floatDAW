import { useState } from "react";
import type { FormEvent } from "react";
import type { MessageKey } from "../locales/en";
import type { TempoChange } from "../types";

const TICKS_PER_BEAT = 960_000;

export interface TempoMapEditorProps {
  changes: TempoChange[];
  busy: boolean;
  /** Tempo used to prefill a new change. */
  currentBpm: number;
  t: (key: MessageKey, vars?: Record<string, string | number>) => string;
  onAdd: (beat: number, bpm: number) => void;
  onSetBpm: (id: string, bpm: number) => void;
  onMove: (id: string, beat: number) => void;
  onDelete: (id: string) => void;
}

type Editing =
  | { mode: "add"; beat: string; bpm: string }
  | { mode: "bpm"; id: string; bpm: string }
  | { mode: "move"; id: string; beat: string }
  | null;

const parsePositive = (value: string): number | null => {
  const parsed = Number(value);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
};

/** Rounded beat for labels only; never used as an edit value. */
const roundBeat = (beat: number): string => String(Math.round(beat * 100) / 100);
/** Exact beat for prefilling edits, so an unchanged Move round-trips to the same BeatTick. */
const exactBeat = (beatTick: number): string => String(beatTick / TICKS_PER_BEAT);

/**
 * Inline tempo-map editor. Every edit is a form inside the disclosure, so the
 * user sees the value being replaced, invalid input is explained in place and
 * Escape cancels without a blocking browser prompt.
 */
export function TempoMapEditor({ changes, busy, currentBpm, t, onAdd, onSetBpm, onMove, onDelete }: TempoMapEditorProps) {
  const [editing, setEditing] = useState<Editing>(null);
  const [error, setError] = useState<string | null>(null);
  const cancel = () => { setEditing(null); setError(null); };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!editing) return;
    if (editing.mode === "add") {
      const beat = parsePositive(editing.beat);
      const bpm = parsePositive(editing.bpm);
      if (beat === null || bpm === null || bpm < 20 || bpm > 400) { setError(t("tempomap.invalid")); return; }
      onAdd(beat, bpm);
    } else if (editing.mode === "bpm") {
      const bpm = parsePositive(editing.bpm);
      if (bpm === null || bpm < 20 || bpm > 400) { setError(t("tempomap.invalid")); return; }
      onSetBpm(editing.id, bpm);
    } else {
      const beat = parsePositive(editing.beat);
      if (beat === null) { setError(t("tempomap.invalid")); return; }
      onMove(editing.id, beat);
    }
    cancel();
  };

  const onFormKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); cancel(); }
  };

  const formActions = (
    <>
      <button type="submit" className="btn-confirm" disabled={busy}>{t("tempomap.apply")}</button>
      <button type="button" disabled={busy} onClick={cancel}>{t("tempomap.cancel")}</button>
      {error && <span className="tempo-map-error" role="alert">{error}</span>}
    </>
  );

  return (
    <div className="tempo-map-body">
      <ul className="tempo-map-list">
        {changes.map((change, index) => {
          const beat = change.start_beat / TICKS_PER_BEAT;
          const label = t("tempomap.editBpm", { beat: roundBeat(beat), bpm: change.bpm.toFixed(1) });
          if (editing && editing.mode !== "add" && editing.id === change.id) {
            return (
              <li key={change.id} className="tempo-map-entry editing">
                <form onSubmit={submit} onKeyDown={onFormKeyDown}>
                  {editing.mode === "bpm" ? (
                    <label>{t("tempomap.promptTempo")}
                      <input type="number" min={20} max={400} step="any" autoFocus value={editing.bpm}
                        onChange={event => setEditing({ ...editing, bpm: event.target.value })} />
                    </label>
                  ) : (
                    <label>{t("tempomap.promptNewBeat")}
                      <input type="number" min={0} step="any" autoFocus value={editing.beat}
                        onChange={event => setEditing({ ...editing, beat: event.target.value })} />
                    </label>
                  )}
                  {formActions}
                </form>
              </li>
            );
          }
          return (
            <li key={change.id} className="tempo-map-entry">
              <button disabled={busy} title={t("tempomap.editBpmTitle")}
                onClick={() => { setError(null); setEditing({ mode: "bpm", id: change.id, bpm: String(change.bpm) }); }}>{label}</button>
              {index > 0 && <button disabled={busy}
                onClick={() => { setError(null); setEditing({ mode: "move", id: change.id, beat: exactBeat(change.start_beat) }); }}>{t("tempomap.move")}</button>}
              {index > 0 && <button disabled={busy} className="danger-text" onClick={() => onDelete(change.id)}>{t("tempomap.delete")}</button>}
            </li>
          );
        })}
      </ul>
      {editing?.mode === "add" ? (
        <form className="tempo-map-add" onSubmit={submit} onKeyDown={onFormKeyDown}>
          <label>{t("tempomap.promptBeat")}
            <input type="number" min={0} step="any" autoFocus value={editing.beat}
              onChange={event => setEditing({ ...editing, beat: event.target.value })} />
          </label>
          <label>{t("tempomap.promptTempo")}
            <input type="number" min={20} max={400} step="any" value={editing.bpm}
              onChange={event => setEditing({ ...editing, bpm: event.target.value })} />
          </label>
          {formActions}
        </form>
      ) : (
        <button disabled={busy} onClick={() => {
          setError(null);
          // Prefill four 4/4 bars after the last change: a typical next section.
          const lastBeat = Math.max(0, ...changes.map(change => change.start_beat / TICKS_PER_BEAT));
          setEditing({ mode: "add", beat: String(lastBeat + 16), bpm: String(currentBpm) });
        }}>{t("tempomap.addChange")}</button>
      )}
    </div>
  );
}
