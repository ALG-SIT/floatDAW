import { Icon } from "./Icon";
import { useRef, useState } from "react";
import { useI18n } from "../i18n";

const MIN = -60;
const MAX = 6;

export function MixerSendRow({ label, description, onToggle, value, saved, enabled, unavailable, disabled, onPreview, onCommit, onCancel, onActions }: {
  label: string;
  description: string;
  onToggle: () => void;
  value: number;
  saved: number;
  enabled: boolean;
  unavailable: boolean;
  disabled: boolean;
  onPreview: (gain: number) => void;
  onCommit: (gain: number) => void;
  onCancel: () => void;
  onActions: (x: number, y: number, menu?: boolean) => void;
}) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false);
  const [dragging, setDragging] = useState(false);
  const start = useRef({ x: 0, y: 0, gain: 0 });
  const input = useRef<HTMLInputElement>(null);
  const pointer = useRef<number | null>(null);
  const draft = useRef<number | null>(null);
  const update = (gain: number) => {
    draft.current = gain;
    onPreview(gain);
  };
  const finish = (commit: boolean) => {
    const gain = draft.current;
    draft.current = null;
    pointer.current = null;
    setDragging(false);
    if (gain === null) return;
    if (commit && !disabled && gain !== saved) onCommit(gain);
    else onCancel();
  };
  const position = (x: number, y: number) => {
    const origin = start.current;
    const gain = origin.gain + (x - origin.x + origin.y - y) * 0.25;
    update(Math.max(MIN, Math.min(MAX, Math.round(gain * 10) / 10)));
  };
  const gainLabel = `${value.toFixed(1)} dB`;
  const routeLabel = unavailable ? `${description} · ${t("send.unavailable")}` : description;
  const clamped = Math.max(MIN, Math.min(MAX, value));
  return <div className={`mixer-send-row${enabled ? "" : " send-off"}`} title={routeLabel}
    onContextMenu={event => {
      event.preventDefault();
      event.stopPropagation();
      input.current?.focus();
      finish(false);
      onActions(event.clientX, event.clientY);
    }}>
    {editing ? <input className="send-db-input" autoFocus type="number" min={MIN} max={MAX} step="any"
      aria-label={`${routeLabel} · dB`} disabled={disabled} defaultValue={value} onFocus={event => event.currentTarget.select()}
      onKeyDown={event => {
        event.stopPropagation();
        if (event.key === "Enter") { event.preventDefault(); event.currentTarget.blur(); }
        if (event.key === "Escape") { event.currentTarget.value = ""; event.currentTarget.blur(); }
      }} onBlur={event => {
        const gain = event.currentTarget.valueAsNumber;
        setEditing(false);
        if (!disabled && Number.isFinite(gain) && gain >= MIN && gain <= MAX && gain !== saved) onCommit(gain);
        input.current?.focus({ preventScroll: true });
      }} /> : <div className="send-route">
      <span className="mixer-send-label">{dragging ? gainLabel : `${unavailable ? "! " : ""}${label}`}</span>
      <button type="button" className="send-power" aria-pressed={enabled} disabled={disabled}
        aria-label={`${routeLabel} · ${t("send.enableToggle")}`} onClick={onToggle}><Icon name="power" size={15} /></button>
      <button type="button" className="send-path" disabled={disabled} aria-haspopup="dialog"
        aria-label={`${routeLabel} · ${t("cmd.updateSendRoute")}`} onClick={event => {
          const bounds = event.currentTarget.getBoundingClientRect();
          onActions(bounds.left, bounds.bottom, true);
        }}>
        <svg width="12" height="15" viewBox="0 0 12 15" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <path d="M3 6l3-3 3 3M3 9l3 3 3-3" />
        </svg>
      </button>
    </div>}
    <div className="send-dial" title={`${routeLabel} · ${gainLabel}`}>
      <i aria-hidden="true" style={{ transform: `rotate(${(clamped - MIN) / (MAX - MIN) * 270 - 135}deg)` }} />
    <input ref={input} type="range" min={MIN} max={MAX} step={0.1} value={clamped}
      disabled={disabled} aria-label={`${routeLabel} · ${t("track.gain")}`} aria-valuetext={gainLabel}
      aria-keyshortcuts="Shift+F10" aria-haspopup="dialog"
      onChange={event => update(event.currentTarget.valueAsNumber)}
      onDoubleClick={() => { finish(false); setEditing(true); }}
      onPointerDown={event => {
        if (event.button !== 0 || event.ctrlKey || pointer.current !== null) return;
        event.preventDefault();
        event.currentTarget.focus();
        event.currentTarget.setPointerCapture(event.pointerId);
        pointer.current = event.pointerId;
        start.current = { x: event.clientX, y: event.clientY, gain: value };
        setDragging(true);
      }}
      onPointerMove={event => { if (pointer.current === event.pointerId) position(event.clientX, event.clientY); }}
      onPointerUp={event => { if (pointer.current === event.pointerId) finish(true); }}
      onPointerCancel={event => { if (pointer.current === event.pointerId) finish(false); }}
      onLostPointerCapture={event => { if (pointer.current === event.pointerId) finish(false); }}
      onKeyDown={event => {
        if (event.key === "Enter") { event.preventDefault(); finish(false); setEditing(true); }
        else if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
          event.preventDefault();
          finish(false);
          const bounds = event.currentTarget.getBoundingClientRect();
          onActions(bounds.left, bounds.bottom);
        } else if (event.key === "Escape") {
          finish(false);
        }
      }}
      onKeyUp={event => {
        if (/^(Arrow(Left|Right|Up|Down)|Home|End|Page(Up|Down))$/.test(event.key) && pointer.current === null) finish(true);
      }}
      onBlur={() => finish(pointer.current === null)} />
    </div>
  </div>;
}