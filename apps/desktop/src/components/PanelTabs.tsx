import { useRef } from "react";

interface Props<T extends string> {
  label: string;
  idPrefix: string;
  tabs: readonly { id: T; label: string }[];
  active: T | null;
  onSelect: (id: T) => void;
  controls: string | ((id: T) => string);
  className?: string;
}

/** Shared dock tabs with roving focus and automatic keyboard activation. */
export function PanelTabs<T extends string>({ label, idPrefix, tabs, active, onSelect, controls, className = "" }: Props<T>) {
  const nav = useRef<HTMLElement>(null);
  return <nav ref={nav} className={`panel-tabs ${className}`} role="tablist" aria-label={label}
    onKeyDown={event => {
      if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key) || !tabs.length) return;
      event.preventDefault();
      event.stopPropagation();
      const buttons = Array.from(nav.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]') ?? []);
      const focused = buttons.indexOf(event.target as HTMLButtonElement);
      const index = focused >= 0 ? focused : Math.max(0, tabs.findIndex(tab => tab.id === active));
      const next = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1
        : (index + (event.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length;
      onSelect(tabs[next].id);
      buttons[next]?.focus();
    }}>
    {tabs.map((tab, index) => <button type="button" key={tab.id} id={`${idPrefix}-tab-${tab.id}`}
      role="tab" aria-selected={active === tab.id} aria-controls={typeof controls === "string" ? controls : controls(tab.id)}
      tabIndex={active === tab.id || active === null && index === 0 ? 0 : -1}
      className={active === tab.id ? "active" : ""} onClick={() => onSelect(tab.id)}>{tab.label}</button>)}
  </nav>;
}
