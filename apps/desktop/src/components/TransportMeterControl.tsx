import { useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useI18n } from "../i18n";
import type { Command, MeterSegment, MeterSignature } from "../types";
import { Icon } from "./Icon";
import "./transport-meter.css";

const PRESETS = [[3, 4], [4, 4], [5, 4], [6, 8], [7, 8], [12, 8]] as const;
const NOTE_VALUES: readonly number[] = [1, 2, 4, 8, 16, 32];
export type MeterEditCommand = Extract<Command, { kind: "set_meter_change_value" }>;
type ErrorField = "numerator" | "denominator" | "groups";

interface Props {
  segment: MeterSegment;
  revision: number;
  disabled: boolean;
  onCommit: (command: MeterEditCommand, baseRevision: number) => void;
}

export function TransportMeterControl({ segment, revision, disabled, onCommit }: Props) {
  const { t } = useI18n();
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const numInput = useRef<HTMLInputElement>(null);
  const denInput = useRef<HTMLSelectElement>(null);
  const groupInput = useRef<HTMLInputElement>(null);
  const [edit, setEdit] = useState<{ segment: MeterSegment; revision: number; mode: "menu" | "custom" }>();
  const [numerator, setNumerator] = useState("");
  const [denominator, setDenominator] = useState("");
  const [groups, setGroups] = useState("");
  const [error, setError] = useState<ErrorField>();
  const mode = disabled ? undefined : edit?.mode;
  const signature = edit?.segment.time_signature ?? segment.time_signature;
  const presetIndex = signature.beat_groups?.length ? -1 : PRESETS.findIndex(([n, d]) =>
    n === signature.numerator && d === signature.denominator);
  const label = t("propG.meter");

  useLayoutEffect(() => {
    if (!mode) return;
    const position = () => {
      const box = popup.current;
      const anchor = trigger.current?.getBoundingClientRect();
      if (!box || !anchor) return;
      const { width, height } = box.getBoundingClientRect();
      const center = anchor.left + anchor.width / 2;
      // DOMRects are in client pixels while fixed offsets inherit html/body zoom.
      const zoom = (Number.parseFloat(getComputedStyle(document.documentElement).zoom) || 1)
        * (Number.parseFloat(getComputedStyle(document.body).zoom) || 1);
      box.style.left = `${Math.max(8, Math.min(center - width / 2, window.innerWidth - width - 8)) / zoom}px`;
      box.style.top = `${Math.max(8, Math.min(anchor.bottom + 6, window.innerHeight - height - 8)) / zoom}px`;
    };
    position();
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(position);
    if (popup.current) observer?.observe(popup.current);
    window.addEventListener("resize", position);
    if (mode === "custom") {
      numInput.current?.focus();
      numInput.current?.select();
    } else {
      popup.current?.querySelector<HTMLButtonElement>('[aria-checked="true"]')?.focus();
    }
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", position);
    };
  }, [mode]);

  // An unrelated busy operation closes this draft; it must not reopen afterwards.
  useLayoutEffect(() => { if (disabled) setEdit(undefined); }, [disabled]);

  const close = () => {
    setEdit(undefined);
    trigger.current?.focus({ preventScroll: true });
  };
  const commit = (next: MeterSignature) => {
    if (!edit || disabled) return;
    close();
    if (next.numerator === signature.numerator && next.denominator === signature.denominator
      && (next.beat_groups ?? []).join("+") === (signature.beat_groups ?? []).join("+")) return;
    onCommit({ kind: "set_meter_change_value", payload: { id: edit.segment.id, ...next } }, edit.revision);
  };
  const openCustom = () => {
    if (!edit) return;
    setNumerator(String(signature.numerator));
    setDenominator(String(signature.denominator));
    setGroups(signature.beat_groups?.join("+") ?? "");
    setError(undefined);
    setEdit({ ...edit, mode: "custom" });
  };
  const commitCustom = () => {
    const n = Number(numerator);
    const d = Number(denominator);
    const grouping = groups.replace(/\s/g, "").replaceAll("＋", "+");
    const beatGroups = grouping ? grouping.split("+").map(Number) : [];
    if (!Number.isInteger(n) || n < 1 || n > 32 || numInput.current?.validity.badInput) {
      setError("numerator");
      numInput.current?.focus();
    } else if (!NOTE_VALUES.includes(d)) {
      setError("denominator");
      denInput.current?.focus();
    } else if (grouping && (!/^[1-9]\d*(\+[1-9]\d*)*$/.test(grouping) || beatGroups.reduce((sum, beat) => sum + beat, 0) !== n)) {
      setError("groups");
      groupInput.current?.focus();
    } else {
      commit({ numerator: n, denominator: d, beat_groups: beatGroups });
    }
  };
  const adjustNumerator = (step: number) => {
    setNumerator(String(Math.max(1, Math.min(32, (Number(numerator) || 1) + step))));
    setError(undefined);
  };

  const visibleMeter = `${segment.time_signature.numerator}/${segment.time_signature.denominator}`;
  return <>
    <button ref={trigger} type="button" className="transport-meter-trigger" disabled={disabled}
      title={label} aria-label={`${label}: ${visibleMeter}`} aria-haspopup={mode === "custom" ? "dialog" : "menu"}
      aria-expanded={!!mode} aria-controls={mode ? id : undefined}
      onClick={() => mode ? close() : setEdit({ segment, revision, mode: "menu" })}>
      <span className="transport-meter-value">{visibleMeter}</span>
      <span className="transport-meter-label">{label}</span>
    </button>
    {mode && createPortal(<>
      <div className="transport-meter-dismiss" aria-hidden="true" onClick={mode === "custom" ? commitCustom : close} />
      <div ref={popup} id={id} data-space-owner className={`transport-meter-popup ${mode}`} role={mode === "menu" ? "menu" : "dialog"}
        aria-modal={mode === "custom" ? true : undefined} aria-label={label}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            close();
          } else if (mode === "menu" && ["ArrowDown", "ArrowUp", "Home", "End", "Tab"].includes(event.key)) {
            if (event.key === "Tab") { close(); return; }
            event.preventDefault();
            event.stopPropagation();
            const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button"));
            const current = items.findIndex(item => item === document.activeElement);
            const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
              : (current + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
            items[next]?.focus();
          } else if (mode === "custom" && event.key === "Tab") {
            const fields = event.currentTarget.querySelectorAll<HTMLElement>("button, input, select");
            const wrap = event.shiftKey ? fields[0] : fields[fields.length - 1];
            if (document.activeElement === wrap) {
              event.preventDefault();
              (event.shiftKey ? fields[fields.length - 1] : fields[0])?.focus();
            }
          } else if (mode === "custom" && event.key === "Enter" && !(event.target instanceof HTMLButtonElement)) {
            event.preventDefault();
            event.stopPropagation();
            commitCustom();
          }
        }}>
        {mode === "menu" ? <>
          {PRESETS.map(([n, d], index) => <button key={`${n}/${d}`} type="button" role="menuitemradio" tabIndex={-1}
            aria-checked={presetIndex === index}
            onClick={() => commit({ numerator: n, denominator: d, beat_groups: [] })}>
            <span aria-hidden="true">{presetIndex === index && <Icon name="check" />}</span>{n}/{d}
          </button>)}
          <hr />
          <button type="button" role="menuitemradio" tabIndex={-1} aria-checked={presetIndex < 0} onClick={openCustom}>
            <span aria-hidden="true">{presetIndex < 0 && <Icon name="check" />}</span>{t("transport.meterCustom")}
          </button>
        </> : <form noValidate onSubmit={event => { event.preventDefault(); commitCustom(); }}>
          <label htmlFor={`${id}-num`}>{t("transport.meterNumerator")}</label>
          <div className="transport-meter-step">
            <button type="button" aria-label={t("transport.meterDecrease")} onClick={() => adjustNumerator(-1)}><Icon name="minus" size={12} /></button>
            <input ref={numInput} id={`${id}-num`} type="number" min={1} max={32} step={1} required value={numerator}
              aria-invalid={error === "numerator"} aria-describedby={error === "numerator" ? `${id}-error` : undefined}
              onChange={event => { setNumerator(event.target.value); setError(undefined); }} />
            <button type="button" aria-label={t("transport.meterIncrease")} onClick={() => adjustNumerator(1)}><Icon name="plus" size={12} /></button>
          </div>
          <label htmlFor={`${id}-den`}>{t("transport.meterNoteValue")}</label>
          <select ref={denInput} id={`${id}-den`} value={denominator}
            aria-invalid={error === "denominator"} aria-describedby={error === "denominator" ? `${id}-error` : undefined}
            onChange={event => { setDenominator(event.target.value); setError(undefined); }}>
            {!NOTE_VALUES.includes(Number(denominator)) && <option value={denominator} disabled>{denominator}</option>}
            {NOTE_VALUES.map(value => <option key={value} value={value}>{value}</option>)}
          </select>
          <label htmlFor={`${id}-groups`}>{t("transport.meterGroups")}</label>
          <input ref={groupInput} id={`${id}-groups`} value={groups} autoComplete="off" spellCheck={false}
            aria-invalid={error === "groups"} aria-describedby={error === "groups" ? `${id}-error` : undefined}
            onChange={event => { setGroups(event.target.value); setError(undefined); }} />
          {error && <small id={`${id}-error`} role="alert">{t(error === "numerator" ? "transport.meterInvalidNumerator"
            : error === "denominator" ? "transport.meterInvalidNoteValue" : "transport.meterInvalidGroups")}</small>}
        </form>}
      </div>
    </>, document.body)}
  </>;
}
