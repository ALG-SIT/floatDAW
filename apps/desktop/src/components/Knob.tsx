import { useI18n } from "../i18n";
import { useEffect, useRef, useState } from "react";

interface Props {
  value: number; min: number; max: number; defaultValue: number; label: string;
  size?: "small" | "normal"; centerSnap?: boolean; step?: number; disabled?: boolean; logarithmic?: boolean;
  /** Optional non-linear taper (e.g. the fader dB law): value -> unit and back. Unit need not be normalised to the range. */
  taper?: { toUnit: (value: number) => number; fromUnit: (unit: number) => number };
  /** Value to mark with a fixed tick on the dial (e.g. unity gain). */
  tickValue?: number;
  format?: (value: number) => string;
  /** Typed-entry unit boundary (e.g. pan shown/typed as integer -100..100 while the value stays -1..1). Returns null to ignore the entry. */
  entry?: { toEntry: (value: number) => string; fromEntry: (raw: string) => number | null };
  onChange: (value: number) => void;
  onCommit: (value: number) => void; onCancel?: () => void;
}

/** Vertical drag, Shift for precision, arrows, and an editable numeric readout.
 * The native range provides slider semantics; its track is replaced by the dial face.
 * One release is one commit. Scrolling over a dial never changes the sound.
 */
export default function Knob({ value, min, max, defaultValue, label, size = "normal", centerSnap,
  step = (max - min) / 100, disabled = false, logarithmic = false, taper, tickValue, format = String, entry, onChange, onCommit, onCancel }: Props) {
  const { t } = useI18n();
  const drag = useRef<{ y: number; value: number; fine: boolean } | null>(null);
  const latest = useRef(value);
  const dirty = useRef(false);
  const anchor = useRef(value);
  const input = useRef<HTMLInputElement>(null);
  const [editing, setEditing] = useState(false);
  const editDone = useRef(false);
  useEffect(() => { latest.current = value; }, [value]);
  const normalized = (next: number) => taper
    ? (taper.toUnit(next) - taper.toUnit(min)) / (taper.toUnit(max) - taper.toUnit(min))
    : logarithmic && min > 0 ? Math.log(Math.max(min, next) / min) / Math.log(max / min) : (next - min) / (max - min);
  const fromNormalized = (next: number) => taper
    ? taper.fromUnit(taper.toUnit(min) + next * (taper.toUnit(max) - taper.toUnit(min)))
    : logarithmic && min > 0 ? min * (max / min) ** next : min + next * (max - min);
  const clamp = (next: number) => Math.max(min, Math.min(max, next));
  const update = (next: number, precision = step) => {
    if (disabled || !Number.isFinite(next)) return;
    if (!dirty.current) anchor.current = latest.current;
    const centered = centerSnap && Math.abs(next) < precision / 2 ? 0 : next;
    const rounded = min + Math.round((centered - min) / precision) * precision;
    latest.current = clamp(Number(rounded.toPrecision(12)));
    dirty.current = true;
    onChange(latest.current);
  };
  const commit = () => {
    if (!disabled && dirty.current) { dirty.current = false; onCommit(latest.current); }
    drag.current = null;
  };
  const cancel = () => {
    if (dirty.current) { if (onCancel) onCancel(); else onChange(anchor.current); }
    dirty.current = false; drag.current = null; latest.current = value;
  };
  const commitEdit = (raw: string) => {
    if (editDone.current) return;
    editDone.current = true;
    const typed = entry ? entry.fromEntry(raw) : /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(raw.trim()) && Number.isFinite(Number(raw)) ? Number(raw) : null;
    if (typed !== null) { update(typed); commit(); }
    setEditing(false); input.current?.focus();
  };
  const angle = -135 + Math.max(0, Math.min(1, normalized(value))) * 270;
  const tickAngle = tickValue === undefined ? null : -135 + Math.max(0, Math.min(1, normalized(tickValue))) * 270;
  return <div className={`knob-control ${size}`} title={`${label}: ${format(value)} · ${t("knob.help")}`} onClick={event => event.stopPropagation()}>
    <div className="knob-body">
      <div className="knob-face" aria-hidden="true">
        {tickAngle !== null && <b className="knob-tick" style={{ transform: `rotate(${tickAngle}deg)` }} />}<i style={{ transform: `rotate(${angle}deg)` }} /></div>
      <input ref={input} type="range" className="knob" min={min} max={max} step="any" value={value} disabled={disabled}
        aria-label={label} aria-valuetext={format(value)}
        onChange={event => update(Number(event.target.value))}
        onDoubleClick={event => { event.stopPropagation(); update(defaultValue); commit(); }}
        onPointerDown={event => {
          if (disabled || event.button !== 0) return;
          event.preventDefault(); event.stopPropagation(); event.currentTarget.focus();
          // Alt-click resets to the default, matching double-click.
          if (event.altKey) { update(defaultValue); commit(); return; }
          drag.current = { y: event.clientY, value: latest.current, fine: event.shiftKey };
          event.currentTarget.setPointerCapture?.(event.pointerId);
        }}
        onPointerMove={event => {
          if (!drag.current || disabled) return;
          // Rebase precision changes on the displayed value. Accumulate raw
          // travel between moves so rounding never loses small pointer deltas.
          if (drag.current.fine !== event.shiftKey) {
            drag.current.value = latest.current;
            drag.current.fine = event.shiftKey;
          }
          const delta = (drag.current.y - event.clientY) / (event.shiftKey ? 1600 : 160);
          drag.current.y = event.clientY;
          if (delta === 0) return;
          drag.current.value = fromNormalized(Math.max(0, Math.min(1, normalized(drag.current.value) + delta)));
          update(drag.current.value, event.shiftKey ? step / 10 : step);
        }}
        onPointerUp={event => { event.stopPropagation(); commit(); }}
        onPointerCancel={cancel}
        onLostPointerCapture={() => { if (drag.current) cancel(); }}
        onBlur={() => { if (dirty.current) commit(); }}
        onKeyDown={event => {
          if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); cancel(); return; }
          const fine = event.shiftKey ? step / 10 : step;
          const delta = { ArrowUp: fine, ArrowRight: fine, ArrowDown: -fine, ArrowLeft: -fine,
            PageUp: step * 10, PageDown: -step * 10 }[event.key];
          const next = event.key === "Home" ? min : event.key === "End" ? max : delta === undefined ? null : latest.current + delta;
          if (next !== null) { event.preventDefault(); event.stopPropagation(); update(next, fine); }
        }}
        onKeyUp={event => {
          if (["ArrowUp", "ArrowRight", "ArrowDown", "ArrowLeft", "PageUp", "PageDown", "Home", "End"].includes(event.key)) {
            event.preventDefault(); event.stopPropagation(); commit();
          }
        }} />
    </div>
    {editing ? <input className="knob-value-input" type="text" inputMode="decimal" aria-label={label}
      defaultValue={entry ? entry.toEntry(value) : value} autoFocus onFocus={event => event.currentTarget.select()} onBlur={event => commitEdit(event.currentTarget.value)}
      onKeyDown={event => {
        event.stopPropagation();
        if (event.key === "Enter") { event.preventDefault(); commitEdit(event.currentTarget.value); }
        if (event.key === "Escape") { event.preventDefault(); editDone.current = true; setEditing(false); input.current?.focus(); }
      }} /> : <button className="knob-value" type="button" disabled={disabled} aria-label={`${label}: ${format(value)}`}
        onClick={() => { editDone.current = false; setEditing(true); }}>{format(value)}</button>}
  </div>;
}

export { formatPan } from "../panUnits";
