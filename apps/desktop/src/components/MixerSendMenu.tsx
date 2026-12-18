import { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useI18n } from "../i18n";
import { useModalFocus } from "../useModalFocus";
import type { PluginBusPort, SendRoute } from "../types";
import { Icon } from "./Icon";

export interface SendChoice {
  destination: string;
  port: PluginBusPort | null;
  label: string;
  reason: string | null;
}

interface SendMenuProps {
  x: number;
  y: number;
  label: string;
  send?: SendRoute;
  choices: SendChoice[];
  onChoose: (choice: SendChoice) => void;
  onCreate?: () => void;
  onDetails: () => void;
  onTogglePre: () => void;
  onRemove: () => void;
  onCopy?: () => void;
  onClose: () => void;
}

export function MixerSendMenu({ x, y, label, send, choices, onChoose, onCreate, onDetails,
  onTogglePre, onRemove, onCopy, onClose }: SendMenuProps) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [branch, setBranch] = useState(false);
  const search = useRef<HTMLInputElement>(null);
  const buses = useRef<HTMLButtonElement>(null);
  const pane = useRef<HTMLDivElement>(null);
  const back = () => {
    setBranch(false);
    requestAnimationFrame(() => buses.current?.focus());
  };
  const { dialogRef, onKeyDown } = useModalFocus({ onEscape: branch ? back : onClose });
  const filter = query.trim().toLowerCase();
  const results = choices.filter(item => item.label.toLowerCase().includes(filter));
  const narrow = window.innerWidth < 525;
  const showMain = !branch || !narrow;
  const above = y > window.innerHeight / 2;
  const left = Math.max(8, Math.min(x, window.innerWidth - 263));
  const flip = left + 508 > window.innerWidth && left >= 253;
  const origin = branch && !narrow && !flip ? Math.min(left, window.innerWidth - 508) : left;

  useLayoutEffect(() => {
    if (!branch) return;
    const menu = pane.current;
    if (!menu) return;
    const anchor = buses.current?.getBoundingClientRect().top ?? y;
    menu.style.top = `${Math.max(8, Math.min(anchor - 6, window.innerHeight - menu.offsetHeight - 8))}px`;
    if (narrow || document.activeElement === buses.current) menu.querySelector<HTMLButtonElement>("button:enabled")?.focus();
  }, [branch, narrow, y, choices.length]);

  const destinations = results.length ? results.map(item => {
    const current = !!send && !send.destination_input && send.destination === item.destination;
    return <button type="button" className="send-choice" key={JSON.stringify([item.destination, item.port])}
      disabled={!!item.reason} title={item.reason ?? item.label} aria-current={current}
      onClick={() => current ? onClose() : onChoose(item)}>
      <span aria-hidden="true">{current && <Icon name="check" size={12} />}</span><span>{item.label}</span>
    </button>;
  }) : <small>{t("common.na")}</small>;

  return createPortal(<div className="send-dialog-backdrop" onClick={event => {
    event.stopPropagation();
    if (event.target === event.currentTarget) onClose();
  }}>
    <div role="dialog" aria-modal="true" aria-label={label} ref={dialogRef} tabIndex={-1}
      onKeyDown={event => {
        onKeyDown(event);
        if (event.nativeEvent.isComposing) return;
        if (branch && event.key === "ArrowLeft" && event.target !== search.current) back();
        if (event.key === "ArrowDown" || event.key === "ArrowUp") {
          event.preventDefault();
          const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>(branch
            ? ".send-menu-branch button:enabled" : "button:enabled"));
          const index = buttons.findIndex(button => button === event.target);
          const next = event.key === "ArrowDown" ? index + 1 : index < 0 ? -1 : index - 1;
          if (buttons.length) buttons.at(next % buttons.length)?.focus();
        }
      }}>
      {showMain && <div className="send-menu" style={{ left: origin,
        ...(above ? { bottom: window.innerHeight - y + 23 } : { top: y + 2 }),
        maxHeight: Math.max(0, (above ? y - 23 : window.innerHeight - y - 2) - 8) }}
        onPointerOver={event => {
          if (event.target instanceof Element && event.target.closest("button,input") && !buses.current?.contains(event.target)) setBranch(false);
        }}>
        <input ref={search} type="search" placeholder={t("send.search")} aria-label={t("send.searchBuses")}
          value={query} onChange={event => { setBranch(false); setQuery(event.target.value); }} />
        {send && !filter ? <>
          <button type="button" onClick={onClose} title={label}><span aria-hidden="true"><Icon name="check" size={12} /></span><span>{label}</span></button>
          <hr />
          {send.source_output ? <small>{t("send.pluginOutputPreFader")}</small> : [false, true].map(pre =>
            <button type="button" key={String(pre)} aria-pressed={pre === send.pre_fader}
              onClick={pre === send.pre_fader ? onClose : onTogglePre}>
              <span aria-hidden="true">{pre === send.pre_fader && <Icon name="check" size={12} />}</span>{t(pre ? "send.preFader" : "send.postFader")}
            </button>)}
          <hr />
          <button type="button" onClick={onRemove}>{t("send.disconnect")}</button>
          <hr />
          <button type="button" className="send-menu-buses" ref={buses} aria-expanded={branch}
            onPointerEnter={() => { if (!narrow) setBranch(true); }} onClick={() => setBranch(true)}
            onKeyDown={event => { if (event.key === "ArrowRight") setBranch(true); }}>
            {t("track.kindBus")}<b aria-hidden="true"><Icon name="chevronRight" size={12} /></b>
          </button>
          <hr />
          <button type="button" className="send-menu-copy" disabled={!onCopy} onClick={onCopy}>{t("send.copyFader")}</button>
          <button type="button" className="send-menu-details" onClick={onDetails}>{t("send.details")}</button>
        </> : <>
          {destinations}
          {!filter && onCreate && <><hr /><button type="button" onClick={onCreate}>{t("send.createBus")}</button></>}
        </>}
      </div>}
      {branch && <div ref={pane} className="send-menu send-menu-branch"
        style={{ left: narrow ? origin : origin + (flip ? -242 : 252) }}>
        {narrow && <button type="button" onClick={back}><Icon name="chevronLeft" size={12} /> {t("send.back")}</button>}
        {destinations}
      </div>}
    </div>
  </div>, document.body);
}
