import { useEffect, useMemo, useRef, useState } from "react";
import type { FormEvent, KeyboardEvent, PointerEvent } from "react";
import type { MessageKey } from "../locales/en";
import type { MeterSegment, TempoChange } from "../types";
import { meterPosition, tickToBarPosition } from "../renderer";
import { THEME_CHANGE_EVENT } from "../theme";
import { useCommitHolds } from "../commitHold";
import { tempoChangeEdit } from "../commitPredictors";
import "./tempo-lane.css";

const TICKS_PER_BEAT = 960_000;
const MIN_BPM = 20;
const MAX_BPM = 400;
const LEFT_AXIS = 60;
const DEFAULT_HEIGHT = 104;
const TITLE_ROW_HEIGHT = 20;
const RULER_ROW_HEIGHT = 18;
const HEADER_HEIGHT = TITLE_ROW_HEIGHT + RULER_ROW_HEIGHT;

export interface TempoLaneProps {
  changes: TempoChange[];
  busy?: boolean;
  currentBpm: number;
  meterSegments?: MeterSegment[];
  sampleRate?: number;
  startTick: number;
  endTick: number;
  width: number;
  height?: number;
  axisWidth?: number;
  /** Hide duplicate heading and ruler when embedded beneath a shared timeline ruler. */
  showHeader?: boolean;
  /** Timeline-owned sample geometry, including tempo changes. */
  tickToX?: (tick: number) => number;
  xToTick?: (x: number) => number;
  t: (key: MessageKey, vars?: Record<string, string | number>) => string;
  onAdd: (beat: number, bpm: number) => void | boolean | Promise<void | boolean>;
  onSetBpm: (id: string, bpm: number) => void | boolean | Promise<void | boolean>;
  onMove: (id: string, beat: number) => void | boolean | Promise<void | boolean>;
  onDelete: (id: string) => void | boolean | Promise<void | boolean>;
  onUpdate: (id: string, beat: number, bpm: number) => void | boolean | Promise<void | boolean>;
}

type EditState = { id: string | null; bpm: string; beat: string } | null;

function niceRange(values: number[]): [number, number] {
  const low = Math.min(...values);
  const high = Math.max(...values);
  const span = high - low;
  const pad = Math.max(10, span * 0.2);
  return [Math.max(MIN_BPM, Math.floor((low - pad) / 10) * 10), Math.min(MAX_BPM, Math.ceil((high + pad) / 10) * 10)];
}

/** Piecewise-constant tempo overview aligned to the visible Piano Roll tick window. */
export function TempoLane({ changes: sourceChanges, busy = false, currentBpm, meterSegments, startTick, endTick, width, height = DEFAULT_HEIGHT, axisWidth = LEFT_AXIS, showHeader = true, tickToX, xToTick, t, onAdd, onSetBpm: sourceSetBpm, onMove: sourceMove, onDelete, onUpdate: sourceUpdate }: TempoLaneProps) {
  // 確定直後、反映が届くまでは確定後のテンポ点を重ねて表示する（編集前の位置・BPMに戻って見えない）。
  const { view: changes, hold: holdChange } = useCommitHolds(sourceChanges);
  const onSetBpm = (id: string, bpm: number) => holdChange(tempoChangeEdit({ id, bpm }), () => sourceSetBpm(id, bpm), `tempo:${id}`);
  const onMove = (id: string, beat: number) => holdChange(tempoChangeEdit({ id, start_beat: beat * TICKS_PER_BEAT }), () => sourceMove(id, beat), `tempo:${id}`);
  const onUpdate = (id: string, beat: number, bpm: number) => holdChange(tempoChangeEdit({ id, start_beat: beat * TICKS_PER_BEAT, bpm }), () => sourceUpdate(id, beat, bpm), `tempo:${id}`);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [themeVersion, setThemeVersion] = useState(0);
  useEffect(() => {
    const repaint = () => setThemeVersion(value => value + 1);
    window.addEventListener(THEME_CHANGE_EVENT, repaint);
    return () => window.removeEventListener(THEME_CHANGE_EVENT, repaint);
  }, []);
  const suppressNextClickRef = useRef(false);
  const [edit, setEdit] = useState<EditState>(null);
  const [error, setError] = useState<string | null>(null);
  const [committing, setCommitting] = useState(false);
  const [drag, setDrag] = useState<{ id: string; pointerId: number; beat: number } | null>(null);
  const sorted = useMemo(() => [...changes].sort((a, b) => a.start_beat - b.start_beat), [changes]);
  const visible = endTick > startTick ? sorted.filter(c => c.start_beat >= startTick && c.start_beat <= endTick) : [];
  const [minBpm, maxBpm] = niceRange([...sorted.map(c => c.bpm), currentBpm]);
  const firstBpmTick = Math.ceil(minBpm / 20) * 20;
  const bpmTicks = Array.from({ length: Math.max(0, Math.floor((maxBpm - firstBpmTick) / 20) + 1) }, (_, index) => firstBpmTick + index * 20);
  const safeWidth = Math.max(1, width - axisWidth);
  const plotHeight = Math.max(12, height - (showHeader ? HEADER_HEIGHT : 0));
  const plotTop = 5;
  const plotBottom = Math.max(plotTop + 8, plotHeight - 8);
  const xFor = (tick: number) => tickToX ? tickToX(tick) : ((tick - startTick) / Math.max(1, endTick - startTick)) * safeWidth;
  const yFor = (bpm: number) => plotBottom - ((bpm - minBpm) / Math.max(1, maxBpm - minBpm)) * (plotBottom - plotTop);
  const tickAtX = (x: number) => xToTick ? xToTick(Math.max(0, Math.min(safeWidth, x))) : startTick + Math.max(0, Math.min(1, x / safeWidth)) * (endTick - startTick);
  const firstBeat = Math.ceil(startTick / TICKS_PER_BEAT);
  const lastBeat = Math.floor(endTick / TICKS_PER_BEAT);
  const beatSpan = Math.max(1, lastBeat - firstBeat + 1);
  const beatStep = Math.max(1, Math.ceil(beatSpan / 48));
  const rulerBeats = Array.from({ length: Math.max(0, Math.floor((lastBeat - firstBeat) / beatStep) + 1) }, (_, i) => firstBeat + i * beatStep);

  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.max(1, Math.round(safeWidth * dpr));
    canvas.height = Math.round(plotHeight * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, safeWidth, plotHeight);
    const styles = getComputedStyle(canvas);
    const grid = styles.getPropertyValue("--line-soft").trim() || "#d9d5cf";
    const text = styles.getPropertyValue("--text-secondary").trim() || "#6d6862";
    const accent = styles.getPropertyValue("--tempo-lane-accent").trim() || "#b86143";
    const fill = styles.getPropertyValue("--tempo-lane-fill").trim() || "rgba(184,97,67,.16)";

    ctx.font = "10px system-ui, sans-serif";
    ctx.textBaseline = "middle";
    ctx.strokeStyle = grid;
    ctx.fillStyle = text;
    for (const bpm of bpmTicks) {
      const y = yFor(bpm);
      ctx.beginPath(); ctx.moveTo(0, y); ctx.lineTo(safeWidth, y); ctx.stroke();
    }
    ctx.strokeStyle = grid;
    for (const beat of rulerBeats) {
      const tick = beat * TICKS_PER_BEAT;
      const x = xFor(tick);
      ctx.beginPath(); ctx.moveTo(x, plotTop); ctx.lineTo(x, plotBottom); ctx.stroke();
    }

    const inRange = sorted.filter(c => c.start_beat < endTick && c.start_beat >= 0);
    const activeBefore = [...sorted].reverse().find(c => c.start_beat <= startTick);
    const points: Array<{ x: number; bpm: number }> = [{ x: 0, bpm: activeBefore?.bpm ?? currentBpm }];
    for (const c of inRange) if (c.start_beat > startTick) points.push({ x: xFor(c.start_beat), bpm: c.bpm });
    points.push({ x: safeWidth, bpm: points.at(-1)?.bpm ?? currentBpm });
    ctx.beginPath();
    ctx.moveTo(points[0].x, yFor(points[0].bpm));
    for (let i = 1; i < points.length; i++) { ctx.lineTo(points[i].x, yFor(points[i - 1].bpm)); ctx.lineTo(points[i].x, yFor(points[i].bpm)); }
    ctx.lineTo(safeWidth, plotBottom); ctx.lineTo(0, plotBottom); ctx.closePath();
    ctx.fillStyle = fill; ctx.fill();
    ctx.beginPath(); ctx.moveTo(points[0].x, yFor(points[0].bpm));
    for (let i = 1; i < points.length; i++) { ctx.lineTo(points[i].x, yFor(points[i - 1].bpm)); ctx.lineTo(points[i].x, yFor(points[i].bpm)); }
    ctx.strokeStyle = accent; ctx.lineWidth = 2.5; ctx.stroke();
  }, [width, plotHeight, axisWidth, startTick, endTick, sorted, minBpm, maxBpm, currentBpm, meterSegments, rulerBeats, tickToX, themeVersion]);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!edit) return;
    const bpm = Number(edit.bpm);
    const beat = Number(edit.beat);
    const changingOrigin = edit.id !== null && edit.id === sorted[0]?.id;
    const duplicate = sorted.some(c => c.id !== edit.id && Math.abs(c.start_beat / TICKS_PER_BEAT - beat) < 0.0001);
    if (!Number.isFinite(bpm) || bpm < MIN_BPM || bpm > MAX_BPM || !Number.isFinite(beat) || beat < 0 || (!changingOrigin && beat <= 0) || duplicate) {
      setError(t("tempomap.invalid")); return;
    }
    setCommitting(true);
    try {
      let result: void | boolean = undefined;
      if (edit.id) {
        const item = sorted.find(c => c.id === edit.id);
        if (!item) return;
        const bpmChanged = Math.abs(item.bpm - bpm) > 0.0001;
        const beatChanged = Math.abs(item.start_beat / TICKS_PER_BEAT - beat) > 0.0001 && item !== sorted[0];
        if (item === sorted[0]) {
          if (bpmChanged) result = await onSetBpm(item.id, bpm);
        } else if (bpmChanged && beatChanged) result = await onUpdate(item.id, beat, bpm);
        else if (bpmChanged) result = await onSetBpm(item.id, bpm);
        else if (beatChanged) result = await onMove(item.id, beat);
      } else result = await onAdd(beat, bpm);
      if (result === false) { setError(t("tempomap.invalid")); return; }
      setEdit(null); setError(null);
    } catch {
      setError(t("tempomap.invalid"));
    } finally { setCommitting(false); }
  };

  const onNodeKeyDown = (event: KeyboardEvent<HTMLButtonElement>, change: TempoChange) => {
    const handledKeys = ["Enter", " ", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Delete", "Backspace", "Escape"];
    if (handledKeys.includes(event.key)) { event.preventDefault(); event.stopPropagation(); }
    if (busy || committing) return;
    const run = (action: () => void | boolean | Promise<void | boolean>) => {
      setCommitting(true);
      Promise.resolve(action()).then(result => { if (result === false) setError(t("tempomap.invalid")); }).catch(() => setError(t("tempomap.invalid"))).finally(() => setCommitting(false));
    };
    const beat = change.start_beat / TICKS_PER_BEAT;
    if (event.key === "Enter" || event.key === " ") { setEdit({ id: change.id, bpm: String(change.bpm), beat: String(beat) }); }
    else if (event.key === "ArrowUp" && change.bpm < MAX_BPM) { run(() => onSetBpm(change.id, Math.min(MAX_BPM, change.bpm + (event.shiftKey ? 5 : 1)))); }
    else if (event.key === "ArrowDown" && change.bpm > MIN_BPM) { run(() => onSetBpm(change.id, Math.max(MIN_BPM, change.bpm - (event.shiftKey ? 5 : 1)))); }
    else if (event.key === "ArrowLeft" && change !== sorted[0]) { run(() => onMove(change.id, Math.max(0.01, beat - (event.shiftKey ? 4 : 1)))); }
    else if (event.key === "ArrowRight" && change !== sorted[0]) { run(() => onMove(change.id, beat + (event.shiftKey ? 4 : 1))); }
    else if ((event.key === "Delete" || event.key === "Backspace") && change !== sorted[0]) { run(() => onDelete(change.id)); }
    else if (event.key === "Escape") { setEdit(null); setError(null); }
  };

  const onNodePointerMove = (event: PointerEvent<HTMLButtonElement>, change: TempoChange) => {
    if (!drag || drag.id !== change.id || event.pointerId !== drag.pointerId || change === sorted[0]) return;
    const rect = event.currentTarget.parentElement?.getBoundingClientRect();
    if (rect) setDrag({ ...drag, beat: Math.max(0.01, tickAtX(event.clientX - rect.left) / TICKS_PER_BEAT) });
  };

  const onPlotClick = (event: PointerEvent<HTMLDivElement>) => {
    if (busy || committing || (event.target as HTMLElement).closest("button")) return;
    const rect = event.currentTarget.getBoundingClientRect();
    const beat = Math.max(0, tickAtX(event.clientX - rect.left) / TICKS_PER_BEAT);
    setEdit({ id: null, beat: beat.toFixed(2), bpm: String(currentBpm) }); setError(null);
  };

  const stopLaneKeyPropagation = (event: KeyboardEvent<HTMLElement>) => {
    if (["Enter", " ", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Delete", "Backspace", "Escape"].includes(event.key)) {
      event.stopPropagation();
    }
  };

  return <section className="tempo-lane" aria-label={t("tempomap.title")} style={{ width, height, gridTemplateRows: showHeader ? undefined : "0px 0px minmax(0, 1fr)" }} onKeyDown={stopLaneKeyPropagation}>
    {showHeader && <><div className="tempo-lane-title"><span className="tempo-lane-dot" />{t("tempomap.title")}</div>
    <div className="tempo-lane-ruler-axis" style={{ width: axisWidth }} aria-hidden="true" />
    <div className="tempo-lane-ruler" style={{ width: safeWidth }} aria-label={t("tempomap.title")}>
      {rulerBeats.map(beat => {
        const tick = beat * TICKS_PER_BEAT;
        const position = meterPosition(tick, meterSegments);
        const label = position.isBar ? String(position.bar) : `${position.bar}.${position.beat}`;
        return <span key={beat} style={{ left: xFor(tick) }}>{label}</span>;
      })}
    </div>
    </>}
    <div className="tempo-lane-axis" style={{ width: axisWidth, height: plotHeight }} aria-label="BPM">
      {bpmTicks.map(bpm => <span className="tempo-lane-axis-value" key={bpm} style={{ top: yFor(bpm) }}>{bpm}</span>)}
    </div>
    <div className="tempo-lane-plot" style={{ width: safeWidth, height: plotHeight }} onPointerDown={onPlotClick}>
      <canvas ref={canvasRef} className="tempo-lane-canvas" aria-hidden="true" />
      {visible.map(change => <button key={change.id} type="button" disabled={busy || committing} className={`tempo-lane-node${change === sorted[0] ? " origin" : ""}`}
        style={{ left: xFor(drag?.id === change.id ? drag.beat * TICKS_PER_BEAT : change.start_beat), top: yFor(change.bpm) }}
        aria-label={t("tempomap.editBpmAtBar", { beat: tickToBarPosition(change.start_beat, meterSegments).toFixed(2), bpm: change.bpm.toFixed(1) })}
        title={`${change.bpm.toFixed(1)} BPM`} onClick={() => { if (suppressNextClickRef.current) { suppressNextClickRef.current = false; return; } setEdit({ id: change.id, bpm: String(change.bpm), beat: String(change.start_beat / TICKS_PER_BEAT) }); setError(null); }}
        onKeyDown={event => onNodeKeyDown(event, change)} onPointerDown={event => { if (!busy && !committing && change !== sorted[0] && event.button === 0) { suppressNextClickRef.current = false; setDrag({ id: change.id, pointerId: event.pointerId, beat: change.start_beat / TICKS_PER_BEAT }); event.currentTarget.setPointerCapture(event.pointerId); } }}
        onPointerMove={event => onNodePointerMove(event, change)} onPointerUp={event => { if (drag?.id === change.id) { const moved = Math.abs(drag.beat - change.start_beat / TICKS_PER_BEAT) > 0.0001; if (moved) { suppressNextClickRef.current = true; window.setTimeout(() => { suppressNextClickRef.current = false; }, 0); setCommitting(true); Promise.resolve(onMove(change.id, drag.beat)).then(result => { if (result === false) setError(t("tempomap.invalid")); }).catch(() => setError(t("tempomap.invalid"))).finally(() => setCommitting(false)); } setDrag(null); if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId); } }}
        onPointerCancel={() => { setDrag(null); suppressNextClickRef.current = false; }} />)}
      {visible.map(change => {
        const displayTick = drag?.id === change.id ? drag.beat * TICKS_PER_BEAT : change.start_beat;
        const nodeX = xFor(displayTick);
        const chipX = Math.max(4, Math.min(safeWidth - 66, nodeX + 8));
        return <span key={`bpm-${change.id}`} className="tempo-lane-chip" style={{ left: chipX, top: Math.max(0, yFor(change.bpm) - 22) }}>{change.bpm.toFixed(1)} BPM</span>;
      })}
    </div>
    <div className="tempo-lane-controls">
      {edit ? <form onSubmit={submit} onKeyDown={event => { if (event.key === "Escape" && !committing) { event.preventDefault(); event.stopPropagation(); setEdit(null); setError(null); } }}>
        <label>{t("tempomap.promptTempo")}<input autoFocus disabled={busy || committing} type="number" min={MIN_BPM} max={MAX_BPM} step="any" value={edit.bpm} onChange={event => setEdit({ ...edit, bpm: event.target.value })} /></label>
        <label>{t("tempomap.promptNewBeat")}<input type="number" min="0" step="any" disabled={busy || committing || (edit.id !== null && edit.id === sorted[0]?.id)} value={edit.beat} onChange={event => setEdit({ ...edit, beat: event.target.value })} /></label>
        <button type="submit" disabled={busy || committing}>{t("tempomap.apply")}</button><button type="button" disabled={committing} onClick={() => { setEdit(null); setError(null); }}>{t("tempomap.cancel")}</button>
        {edit.id && edit.id !== sorted[0]?.id && <button type="button" className="danger-text" disabled={busy || committing} onClick={() => { setCommitting(true); Promise.resolve(onDelete(edit.id!)).then(result => { if (result !== false) setEdit(null); }).catch(() => setError(t("tempomap.invalid"))).finally(() => setCommitting(false)); }}>{t("tempomap.delete")}</button>}
        {error && <span role="alert">{error}</span>}
      </form> : <button type="button" disabled={busy || committing} onClick={() => { const last = sorted.at(-1); setEdit({ id: null, bpm: String(currentBpm), beat: String((last?.start_beat ?? startTick) / TICKS_PER_BEAT + 4) }); }}>{t("tempomap.addChange")}</button>}
    </div>
  </section>;
}
