import { useEffect, useRef, useState } from "react";
import { dbToUnit, FADER_MAX_DB, FADER_MIN_DB, formatDb, snapDb, unitToDb } from "./dbMapping";
import { useI18n } from "../i18n";

/**
 * `onCommit` always receives the value being committed. One-shot gestures (double-click,
 * wheel, typed entry) change and commit in the same event, before the parent re-renders, so
 * a parent reading its own draft state would otherwise commit the previous value.
 */
interface Props { value: number; onChange: (value: number) => void; onCommit: (value: number) => void; onCancel?: () => void; }
export default function Fader({ value, onChange, onCommit, onCancel }: Props) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false);
  // Latest value emitted by this control (or received from the parent).
  const latest = useRef(value);
  useEffect(() => { latest.current = value; }, [value]);
  const emit = (next: number) => {
    latest.current = next;
    onChange(next);
  };
  const setFromPointer = (element: HTMLElement, clientY: number, fine: boolean) => {
    const rect = element.getBoundingClientRect();
    let next = unitToDb(1 - (clientY - rect.top) / rect.height);
    if (fine) next = latest.current + (next - latest.current) * .15;
    emit(snapDb(next, fine ? .15 : .7));
  };
  const travelRef = useRef<HTMLDivElement>(null);
  const handlersRef = useRef({ emit, onCommit });
  handlersRef.current = { emit, onCommit };
  // React registers `onWheel` as a passive listener, where preventDefault() is ignored and the
  // surrounding panel scrolls while the gain changes. Attach a non-passive native listener.
  useEffect(() => {
    const element = travelRef.current;
    if (!element) return;
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const next = snapDb(Math.max(FADER_MIN_DB, Math.min(FADER_MAX_DB,
        latest.current + (event.deltaY < 0 ? 1 : -1) * (event.shiftKey ? .1 : .5))), .12);
      handlersRef.current.emit(next);
      handlersRef.current.onCommit(next);
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    return () => element.removeEventListener("wheel", onWheel);
  }, []);
  return <div className="fader-control">
    <div className="fader-scale">{[6, 0, -24, -48, FADER_MIN_DB].map(db => <i key={db} style={{ bottom: `${dbToUnit(db) * 100}%` }}>{db > 0 ? "+6" : db <= FADER_MIN_DB ? "−∞" : db}</i>)}</div>
    <div ref={travelRef} className="fader-travel" role="slider" aria-label={t("track.gain")} aria-valuemin={FADER_MIN_DB} aria-valuemax={FADER_MAX_DB} aria-valuenow={value}
      onDoubleClick={() => { emit(0); onCommit(0); }}
      onPointerDown={(event) => { event.currentTarget.setPointerCapture(event.pointerId); setFromPointer(event.currentTarget, event.clientY, event.shiftKey); }}
      onPointerMove={(event) => { if (event.currentTarget.hasPointerCapture(event.pointerId)) setFromPointer(event.currentTarget, event.clientY, event.shiftKey); }}
      onPointerUp={(event) => { event.currentTarget.releasePointerCapture(event.pointerId); onCommit(latest.current); }}
      onPointerCancel={() => onCancel?.()}>
      <span style={{ bottom: `calc(${dbToUnit(value) * 100}% - 7px)` }} />
    </div>
    {editing ? <input className="fader-value-input" autoFocus defaultValue={value.toFixed(1)} onBlur={(e) => { const raw = e.target.value.trim(); const parsed = Number(raw); if (raw !== "" && Number.isFinite(parsed)) { const next = Math.max(FADER_MIN_DB, Math.min(FADER_MAX_DB, parsed)); emit(next); onCommit(next); } setEditing(false); }} onKeyDown={e => e.key === "Enter" && e.currentTarget.blur()} /> : <button className="fader-value" onClick={() => setEditing(true)}>{formatDb(value)} dB</button>}
  </div>;
}
