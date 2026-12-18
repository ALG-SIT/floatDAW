import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useI18n } from "../i18n";
import { Icon } from "./Icon";
import Knob from "./Knob";
import "./metronome-control.css";

/** Count-in choices in bars (index = bars), shared with the command palette. */
export const COUNT_IN_OPTIONS = ["uiTidy.countInNone", "transport.countInOneBar", "transport.countInTwoBars"] as const;

interface Props {
  enabled: boolean;
  disabled: boolean;
  recording: boolean;
  countInBars: number;
  onToggle: () => void;
  onCountIn: (bars: number) => void;
  onSettings: () => void;
  /** メトロノーム音量（0〜1）。省略時は音量の操作を出さない。 */
  volume?: number;
  /** ドラッグ中も鳴っているクリックへ即時反映する。 */
  onVolume?: (volume: number) => void;
  /** 操作の確定時に設定へ保存する。 */
  onVolumeCommit?: (volume: number) => void;
}

export function MetronomeControl({ enabled, disabled, recording, countInBars, onToggle, onCountIn, onSettings, volume, onVolume, onVolumeCommit }: Props) {
  const { t } = useI18n();
  const trigger = useRef<HTMLButtonElement>(null);
  const closedByTrigger = useRef(false);
  const menu = useRef<HTMLDivElement>(null);
  const id = useId();
  const [open, setOpen] = useState(false);
  const label = t("transport.metronome");
  const close = (restoreFocus: boolean) => {
    setOpen(false);
    if (restoreFocus) trigger.current?.focus();
  };
  const select = (action: () => void) => {
    close(true);
    action();
  };

  useLayoutEffect(() => {
    const popup = menu.current;
    const anchor = trigger.current?.getBoundingClientRect();
    if (!open || !popup || !anchor) return;
    const rect = popup.getBoundingClientRect();
    popup.style.left = `${Math.max(8, Math.min(anchor.left, window.innerWidth - rect.width - 8))}px`;
    popup.style.top = `${Math.max(8, Math.min(anchor.bottom + 6, window.innerHeight - rect.height - 8))}px`;
    popup.querySelector("button")?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const dismiss = (event: PointerEvent) => {
      if (!(event.target instanceof Node) || menu.current?.contains(event.target)) return;
      // Pressing the button while the menu is open only closes the menu.
      if (trigger.current?.contains(event.target)) closedByTrigger.current = true;
      setOpen(false);
    };
    const resize = () => setOpen(false);
    window.addEventListener("pointerdown", dismiss, true);
    window.addEventListener("resize", resize);
    return () => {
      window.removeEventListener("pointerdown", dismiss, true);
      window.removeEventListener("resize", resize);
    };
  }, [open]);

  return <>
    <button ref={trigger} type="button" className={`transport-metronome${enabled ? " active" : ""}`}
      disabled={disabled} aria-label={label} title={label} aria-pressed={enabled}
      aria-haspopup="menu" aria-expanded={open} aria-controls={open ? id : undefined}
      onClick={() => {
        if (closedByTrigger.current) { closedByTrigger.current = false; return; }
        onToggle();
      }}
      onContextMenu={event => { event.preventDefault(); setOpen(true); }}
      onPointerDown={() => { if (!open) closedByTrigger.current = false; }}
      onKeyDown={event => {
        closedByTrigger.current = false;
        if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
          event.preventDefault();
          setOpen(true);
        }
      }}><Icon name="metronome" /></button>
    {open && createPortal(<div ref={menu} id={id} className="metronome-menu" role="menu" aria-label={label}
      onBlur={event => {
        if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
      }}
      onKeyDown={event => {
        // 音量スライダー上の矢印キーはスライダー自身の操作に使う。
        const onSlider = event.target instanceof HTMLInputElement;
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          close(true);
        } else if (!onSlider && (event.key === "ArrowUp" || event.key === "ArrowDown" || event.key === "Home" || event.key === "End")) {
          event.preventDefault();
          const items = Array.from(event.currentTarget.querySelectorAll("button"));
          const current = items.findIndex(item => item === document.activeElement);
          const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
            : (current + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
          items[next]?.focus();
        }
      }}>
      <button type="button" role="menuitemcheckbox" aria-checked={enabled} tabIndex={-1} onClick={() => select(onToggle)}>
        <span aria-hidden="true">{enabled ? <Icon name="check" /> : null}</span>{t("uiTidy.metronome")}
      </button>
      <hr role="separator" />
      <div role="group" aria-labelledby={`${id}-count-in`}>
        <div id={`${id}-count-in`} className="metronome-menu-heading">{t("transport.countIn")}</div>
        {COUNT_IN_OPTIONS.map((key, bars) => (
          <button key={key} type="button" role="menuitemradio" aria-checked={bars === countInBars}
            aria-disabled={recording || disabled} tabIndex={-1}
            onClick={() => { if (!recording && !disabled) select(() => onCountIn(bars)); }}>
            <span aria-hidden="true">{bars === countInBars ? <Icon name="check" /> : null}</span>{t(key)}
          </button>
        ))}
      </div>
      {volume !== undefined && onVolume && <>
        <hr role="separator" />
        <div className="metronome-menu-volume">
          <span className="metronome-menu-heading">{t("fbSettings.metronomeVolume")}</span>
          <Knob variant="fader" label={t("fbSettings.metronomeVolume")} value={volume} min={0} max={1} step={0.01} defaultValue={1}
            disabled={disabled} format={value => `${Math.round(value * 100)}%`}
            onChange={onVolume} onCommit={value => onVolumeCommit?.(value)} />
        </div>
      </>}
      <hr role="separator" />
      <button type="button" role="menuitem" tabIndex={-1} onClick={() => select(onSettings)}><span aria-hidden="true" />{t("uiTidy.metronomeSettings")}</button>
    </div>, document.body)}
  </>;
}
