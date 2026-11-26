import { useRef } from "react";
import { useI18n } from "../i18n";

const MIN = -60;
const MAX = 6;

export function MixerSendRow({ label, value, saved, enabled, unavailable, disabled, onPreview, onCommit, onCancel, onActions }: {
  label: string;
  value: number;
  saved: number;
  enabled: boolean;
  unavailable: boolean;
  disabled: boolean;
  onPreview: (gain: number) => void;
  onCommit: (gain: number) => void;
  onCancel: () => void;
  onActions: (x: number, y: number) => void;
}) {
  const { t } = useI18n();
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
    if (gain === null) return;
    if (commit && !disabled && gain !== saved) onCommit(gain);
    else onCancel();
  };
  const position = (node: HTMLInputElement, x: number) => {
    const bounds = node.getBoundingClientRect();
    const fraction = Math.max(0, Math.min(1, (x - bounds.left) / bounds.width));
    update(Math.round((MIN + fraction * (MAX - MIN)) * 2) / 2);
  };
  const gainLabel = `${value.toFixed(1)} dB`;
  const routeLabel = unavailable ? `${label} · ${t("send.unavailable")}` : label;
  const clamped = Math.max(MIN, Math.min(MAX, value));
  return <div className={`mixer-send-row${enabled ? "" : " send-off"}`} title={routeLabel}
    onContextMenu={event => {
      event.preventDefault();
      event.stopPropagation();
      input.current?.focus();
      finish(false);
      onActions(event.clientX, event.clientY);
    }}>
    <span className="mixer-send-arrow" aria-hidden="true">{unavailable ? "!" : "→"}</span>
    <span className="mixer-send-label">{label}</span>
    <span className="mixer-send-value">{gainLabel}</span>
    <span className="mixer-send-meter" aria-hidden="true"><span style={{ width: `${(clamped - MIN) / (MAX - MIN) * 100}%` }} /></span>
    <input ref={input} type="range" min={MIN} max={MAX} step={0.5} value={clamped}
      disabled={disabled} aria-label={`${routeLabel} · ${t("track.gain")}`} aria-valuetext={gainLabel}
      aria-keyshortcuts="Shift+F10" aria-haspopup="dialog"
      onChange={event => update(event.currentTarget.valueAsNumber)}
      onPointerDown={event => {
        if (event.button !== 0 || event.ctrlKey || pointer.current !== null) return;
        event.preventDefault();
        event.currentTarget.focus();
        event.currentTarget.setPointerCapture(event.pointerId);
        pointer.current = event.pointerId;
        position(event.currentTarget, event.clientX);
      }}
      onPointerMove={event => { if (pointer.current === event.pointerId) position(event.currentTarget, event.clientX); }}
      onPointerUp={event => { if (pointer.current === event.pointerId) finish(true); }}
      onPointerCancel={event => { if (pointer.current === event.pointerId) finish(false); }}
      onLostPointerCapture={event => { if (pointer.current === event.pointerId) finish(false); }}
      onKeyDown={event => {
        if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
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
  </div>;
}
