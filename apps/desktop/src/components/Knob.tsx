import { useI18n } from "../i18n";
import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";

interface Props {
  value: number; min: number; max: number; defaultValue: number; label: string;
  size?: "small" | "normal"; centerSnap?: boolean; step?: number; disabled?: boolean; logarithmic?: boolean;
  /** Optional non-linear taper (e.g. the fader dB law): value -> unit and back. Unit need not be normalised to the range. */
  taper?: { toUnit: (value: number) => number; fromUnit: (unit: number) => number };
  /** Value to mark with a fixed tick on the dial (e.g. unity gain). */
  tickValue?: number;
  format?: (value: number) => string;
  /** Typed-entry unit boundary (e.g. pan shown/typed as integer -100..100 while the value stays -1..1). Returns null to ignore the entry. */
  entry?: { toEntry: (value: number) => string; fromEntry: (raw: string) => number | null; exact?: boolean };
  /** `dial` (default) is the round knob; `fader` is a horizontal slider dragged left/right. */
  variant?: "dial" | "fader";
  /** Decorative content drawn behind a fader's thumb (e.g. the track level meter). */
  overlay?: ReactNode;
  /** Hide the always-on readout; double-click still opens the numeric entry in place. */
  hideValue?: boolean;
  onChange: (value: number) => void;
  onCommit: (value: number) => void; onCancel?: () => void;
}

/** Drag (vertical for dials, horizontal for faders), Shift for precision, arrows, and an
 * editable numeric readout. Double-click opens the numeric entry; Option/Alt-click resets.
 * The native range provides slider semantics; its track is replaced by the dial face.
 * One release is one commit. Scrolling over a dial never changes the sound.
 */
export default function Knob({ value, min, max, defaultValue, label, size = "normal", centerSnap,
  step = (max - min) / 100, disabled = false, logarithmic = false, taper, tickValue, format = String, entry, variant = "dial", overlay, hideValue = false, onChange, onCommit, onCancel }: Props) {
  const { t, th } = useI18n();
  const knobHelp = th("knob.help");
  const drag = useRef<{ pos: number; span: number; value: number; fine: boolean } | null>(null);
  const fader = variant === "fader";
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
  const update = (next: number, precision: number | null = step) => {
    if (disabled || !Number.isFinite(next)) return;
    if (!dirty.current) anchor.current = latest.current;
    if (precision !== null) {
      const centered = centerSnap && Math.abs(next) < precision / 2 ? 0 : next;
      const rounded = min + Math.round((centered - min) / precision) * precision;
      next = Number(rounded.toPrecision(12));
    }
    latest.current = clamp(next);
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
  /** `refocus` returns focus to the control after Enter; a blur keeps focus where the user moved it. */
  const commitEdit = (raw: string, refocus = true) => {
    if (editDone.current) return;
    editDone.current = true;
    const typed = entry ? entry.fromEntry(raw) : /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(raw.trim()) && Number.isFinite(Number(raw)) ? Number(raw) : null;
    // A rounded readout is not an edit. Explicit positions need not fall on a drag step.
    if (typed !== null && (!entry?.exact || raw !== entry.toEntry(value))) {
      update(typed, entry?.exact ? null : step);
      commit();
    }
    setEditing(false); if (refocus) input.current?.focus();
  };
  const unit = Math.max(0, Math.min(1, normalized(value)));
  const angle = -135 + unit * 270;
  const tickAngle = tickValue === undefined ? null : -135 + Math.max(0, Math.min(1, normalized(tickValue))) * 270;
  // Value arc for ring-style dials: bipolar ranges grow from the centre, others from the minimum.
  const origin = min < 0 && max > 0 ? Math.max(0, Math.min(1, normalized(0))) * 270 : 0;
  const bodyStyle = { "--knob-arc-from": `${Math.min(origin, unit * 270)}deg`, "--knob-arc-to": `${Math.max(origin, unit * 270)}deg`, "--knob-unit": unit } as CSSProperties;
  const openEntry = () => { if (disabled) return; editDone.current = false; setEditing(true); };
  return <div className={`knob-control ${size}${fader ? " fader" : ""}${editing ? " editing" : ""}`} title={knobHelp ? `${label}: ${format(value)} · ${knobHelp}` : `${label}: ${format(value)}`} onClick={event => event.stopPropagation()}>
    <div className="knob-body" style={bodyStyle}>
      {fader
        ? <div className="knob-face" aria-hidden="true">{overlay}<span className="knob-thumb" /></div>
        : <div className="knob-face" aria-hidden="true">
          {tickAngle !== null && <b className="knob-tick" style={{ transform: `rotate(${tickAngle}deg)` }} />}<i style={{ transform: `rotate(${angle}deg)` }} /></div>}
      <input ref={input} type="range" className="knob" min={min} max={max} step="any" value={value} disabled={disabled}
        aria-label={label} aria-valuetext={format(value)}
        onChange={event => update(Number(event.target.value))}
        onDoubleClick={event => { event.stopPropagation(); if (dirty.current) commit(); openEntry(); }}
        onPointerDown={event => {
          if (disabled || event.button !== 0) return;
          event.preventDefault(); event.stopPropagation(); event.currentTarget.focus();
          // Option/Alt-click resets to the default (double-click types a value).
          if (event.altKey) { update(defaultValue); commit(); return; }
          // Faders follow the pointer across their width; dials use a fixed vertical travel.
          const span = fader ? Math.max(40, event.currentTarget.getBoundingClientRect().width) : 160;
          drag.current = { pos: fader ? event.clientX : -event.clientY, span, value: latest.current, fine: event.shiftKey };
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
          const pos = fader ? event.clientX : -event.clientY;
          const delta = (pos - drag.current.pos) / (drag.current.span * (event.shiftKey ? 10 : 1));
          drag.current.pos = pos;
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
          if (event.key === "Enter") { event.preventDefault(); event.stopPropagation(); openEntry(); return; }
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
    {editing ? <input className="knob-value-input" type="text" inputMode={entry ? "text" : "decimal"} aria-label={label}
      defaultValue={entry ? entry.toEntry(value) : value} autoFocus onFocus={event => event.currentTarget.select()} onBlur={event => commitEdit(event.currentTarget.value, false)}
      onDoubleClick={event => event.stopPropagation()}
      onKeyDown={event => {
        event.stopPropagation();
        if (event.key === "Enter") { event.preventDefault(); commitEdit(event.currentTarget.value); }
        if (event.key === "Escape") { event.preventDefault(); editDone.current = true; setEditing(false); input.current?.focus(); }
      }} /> : !hideValue && <button className="knob-value" type="button" disabled={disabled} aria-label={`${label}: ${format(value)}`}
        onClick={openEntry}>{format(value)}</button>}
  </div>;
}

export { formatPan } from "../panUnits";
