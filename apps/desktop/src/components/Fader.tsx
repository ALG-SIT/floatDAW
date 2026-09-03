import { useState } from "react";
import { dbToUnit, FADER_MAX_DB, FADER_MIN_DB, formatDb, snapDb, unitToDb } from "./dbMapping";
import { useI18n } from "../i18n";

interface Props { value: number; onChange: (value: number) => void; onCommit: () => void; onCancel?: () => void; }
export default function Fader({ value, onChange, onCommit, onCancel }: Props) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false);
  const setFromPointer = (element: HTMLElement, clientY: number, fine: boolean) => {
    const rect = element.getBoundingClientRect();
    let next = unitToDb(1 - (clientY - rect.top) / rect.height);
    if (fine) next = value + (next - value) * .15;
    onChange(snapDb(next, fine ? .15 : .7));
  };
  return <div className="fader-control">
    <div className="fader-scale">{[6, 0, -24, -48, FADER_MIN_DB].map(db => <i key={db} style={{ bottom: `${dbToUnit(db) * 100}%` }}>{db > 0 ? "+6" : db <= FADER_MIN_DB ? "−∞" : db}</i>)}</div>
    <div className="fader-travel" role="slider" aria-label={t("track.gain")} aria-valuemin={FADER_MIN_DB} aria-valuemax={FADER_MAX_DB} aria-valuenow={value}
      onDoubleClick={() => { onChange(0); queueMicrotask(onCommit); }}
      onWheel={(event) => { event.preventDefault(); onChange(snapDb(Math.max(FADER_MIN_DB, Math.min(FADER_MAX_DB, value + (event.deltaY < 0 ? 1 : -1) * (event.shiftKey ? .1 : .5))), .12)); queueMicrotask(onCommit); }}
      onPointerDown={(event) => { event.currentTarget.setPointerCapture(event.pointerId); setFromPointer(event.currentTarget, event.clientY, event.shiftKey); }}
      onPointerMove={(event) => { if (event.currentTarget.hasPointerCapture(event.pointerId)) setFromPointer(event.currentTarget, event.clientY, event.shiftKey); }}
      onPointerUp={(event) => { event.currentTarget.releasePointerCapture(event.pointerId); onCommit(); }}
      onPointerCancel={() => onCancel?.()}>
      <span style={{ bottom: `calc(${dbToUnit(value) * 100}% - 7px)` }} />
    </div>
    {editing ? <input className="fader-value-input" autoFocus defaultValue={value.toFixed(1)} onBlur={(e) => { const next = Number(e.target.value); if (Number.isFinite(next)) { onChange(Math.max(FADER_MIN_DB, Math.min(FADER_MAX_DB, next))); queueMicrotask(onCommit); } setEditing(false); }} onKeyDown={e => e.key === "Enter" && e.currentTarget.blur()} /> : <button className="fader-value" onClick={() => setEditing(true)}>{formatDb(value)} dB</button>}
  </div>;
}
