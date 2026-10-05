import { useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";
import { Icon } from "./Icon";

/**
 * Status-bar audio event log. Renders nothing while there is nothing to report,
 * so a healthy session shows no "events: 0" noise. The popover is anchored to
 * the (positioned) status bar rather than to the button, which opens it upward
 * above the dock and keeps it inside the window at any width.
 */
export function AudioEventHistory({ events }: { events: readonly string[] }) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const hasEvents = events.length > 0;

  useEffect(() => {
    if (!open) return;
    const outside = (event: Event) => {
      if (event.target instanceof Node && !ref.current?.contains(event.target)) setOpen(false);
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      setOpen(false);
      ref.current?.querySelector("button")?.focus();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", keydown);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", keydown);
    };
  }, [open]);

  if (!hasEvents) return null;
  const label = t("statusbar.audioEvents", { count: events.length });
  return (
    <div ref={ref} className="audio-event-history">
      <button type="button" className="audio-event-toggle" aria-expanded={open} aria-controls={open ? "audio-event-popover" : undefined} onClick={() => setOpen(value => !value)}>
        <Icon name={open ? "chevronDown" : "chevronUp"} size={12} />
        {label}
      </button>
      {open && (
        <div id="audio-event-popover" className="audio-event-popover" role="region" aria-label={label}>
          {events.map((event, index) => <p key={index}>{event}</p>)}
        </div>
      )}
    </div>
  );
}
