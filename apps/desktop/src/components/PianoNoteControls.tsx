import { Fragment, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from "react";
import { createPortal } from "react-dom";
import { useI18n } from "../i18n";
import { PIANO_NOTE_ACTIONS, pianoNoteShortcut, type PianoNoteAction } from "../pianoNoteShortcuts";
import { QUANTIZE_GRIDS, type QuantizePreferences } from "../quantizePreferences";
import { chordLabel } from "./ShortcutsDialog";
import { Icon } from "./Icon";

type Point = { x: number; y: number };

// The dock and the toolbar's scroll area can clip children. Position both
// overlays in client space, accounting for the app's UI scale at the portal root.
function usePianoOverlay(
  open: boolean,
  getAnchor: () => Point,
  close: () => void,
  trigger?: RefObject<HTMLElement | null>,
) {
  const ref = useRef<HTMLDivElement>(null);
  const latest = useRef({ getAnchor, close });
  latest.current = { getAnchor, close };
  useLayoutEffect(() => {
    const panel = ref.current;
    if (!open || !panel) return;
    const position = () => {
      const { x, y } = latest.current.getAnchor();
      const scale = (parseFloat(getComputedStyle(document.documentElement).zoom) || 1)
        * (parseFloat(getComputedStyle(document.body).zoom) || 1);
      panel.style.maxWidth = `${Math.max(0, window.innerWidth - 16) / scale}px`;
      panel.style.maxHeight = `${Math.max(0, window.innerHeight - 16) / scale}px`;
      const rect = panel.getBoundingClientRect();
      const top = y + rect.height > window.innerHeight - 8
        ? y - rect.height - (trigger?.current?.getBoundingClientRect().height ?? 0) - 8 : y;
      panel.style.left = `${Math.max(8, Math.min(x, window.innerWidth - rect.width - 8)) / scale}px`;
      panel.style.top = `${Math.max(8, Math.min(top, window.innerHeight - rect.height - 8)) / scale}px`;
    };
    const dismissOutside = (event: Event) => {
      if (event.target instanceof Node && !panel.contains(event.target) && !trigger?.current?.contains(event.target)) latest.current.close();
    };
    position();
    panel.querySelector<HTMLElement>('button, select')?.focus({ preventScroll: true });
    window.addEventListener("resize", position);
    window.addEventListener("scroll", position, true);
    document.addEventListener("pointerdown", dismissOutside, true);
    document.addEventListener("focusin", dismissOutside, true);
    return () => {
      window.removeEventListener("resize", position);
      window.removeEventListener("scroll", position, true);
      document.removeEventListener("pointerdown", dismissOutside, true);
      document.removeEventListener("focusin", dismissOutside, true);
    };
  }, [open, trigger]);
  return ref;
}

export function PianoNoteMenu({ anchor, onClose, restoreFocus, onAction }: {
  anchor: Point;
  onClose: () => void;
  restoreFocus: () => void;
  onAction: (action: PianoNoteAction) => void;
}) {
  const { t } = useI18n();
  const ref = usePianoOverlay(true, () => anchor, onClose);
  const dismiss = () => { onClose(); restoreFocus(); };
  const handleKey = (event: KeyboardEvent<HTMLDivElement>) => {
    event.stopPropagation();
    if (event.key === "Escape" || event.key === "Tab") {
      if (event.key === "Escape") event.preventDefault();
      dismiss();
    } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
      event.preventDefault();
      const items = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button")];
      const current = items.findIndex(item => item === document.activeElement);
      const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
        : (current + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
      items[next]?.focus();
    }
  };
  return createPortal(
    <div className="piano-note-overlay piano-note-menu" ref={ref} role="menu" aria-label={t("piano.noteActions")}
      onKeyDown={handleKey} onContextMenu={event => event.preventDefault()}>
      {(Object.keys(PIANO_NOTE_ACTIONS) as PianoNoteAction[]).map(action => <Fragment key={action}>
        {action === "duplicate" && <hr role="separator" />}
        <button type="button" role="menuitem" tabIndex={-1} className={action === "delete" ? "danger" : undefined}
          onClick={() => { dismiss(); onAction(action); }}>
          {t(PIANO_NOTE_ACTIONS[action].label)}
          <kbd aria-hidden="true">{action === "delete" ? "⌫" : chordLabel(pianoNoteShortcut(action))}</kbd>
        </button>
      </Fragment>)}
    </div>, document.body);
}

export function PianoQuantizeSplit({ preferences, onPreferencesChange, disabled, onQuantize }: {
  preferences: QuantizePreferences;
  onPreferencesChange: (next: QuantizePreferences) => void;
  disabled: boolean;
  onQuantize: () => void;
}) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const panelId = useId();
  const panel = usePianoOverlay(open, () => {
    const rect = trigger.current?.getBoundingClientRect();
    return { x: rect?.left ?? 0, y: (rect?.bottom ?? 0) + 6 };
  }, () => setOpen(false), trigger);
  const hint = `${t("piano.quantize")} (${chordLabel(pianoNoteShortcut("quantize"))})`;
  const settings = t("pianoTidy.quantizeSettings");
  return <div className="piano-quantize-split" role="group" aria-label={t("piano.quantize")}>
    <button type="button" className="tool-btn" aria-label={t("piano.quantize")} title={hint} aria-keyshortcuts="Q"
      disabled={disabled} onClick={() => { setOpen(false); onQuantize(); }}>{t("piano.quantize")}</button>
    <button type="button" className="tool-btn" ref={trigger} aria-expanded={open} aria-haspopup="dialog"
      aria-controls={open ? panelId : undefined} aria-label={settings} title={settings} onClick={() => setOpen(value => !value)}>
      <Icon name="chevronDown" />
    </button>
    {open && createPortal(
      <div ref={panel} id={panelId} className="piano-note-overlay piano-quantize-settings" role="dialog" aria-labelledby={`${panelId}-title`}
        onKeyDown={event => {
          event.stopPropagation();
          if (event.key === "Escape") {
            event.preventDefault();
            setOpen(false);
            trigger.current?.focus({ preventScroll: true });
          }
        }}>
        <h3 id={`${panelId}-title`}>{settings}</h3>
        <label>{t("pianoTidy.grid")}
          <select value={preferences.grid} onChange={event => {
            const grid = QUANTIZE_GRIDS.find(grid => grid === event.target.value);
            if (grid) onPreferencesChange({ ...preferences, grid });
          }}>{QUANTIZE_GRIDS.map(grid => <option key={grid} value={grid}>{grid}</option>)}</select>
        </label>
        {([ ["strength", "piano.quantizeStrength"], ["swing", "piano.quantizeSwing"] ] as const).map(([field, label]) => {
          const percent = Math.round(preferences[field] * 100);
          return <label key={field}>
            {t(label)}
            <input type="range" min={0} max={100} value={percent} aria-label={t(label)} aria-valuetext={`${percent}%`}
              onChange={event => onPreferencesChange({ ...preferences, [field]: Number(event.target.value) / 100 })} />
            <output aria-hidden="true">{percent}%</output>
          </label>;
        })}
        <label>{t("piano.quantizeEnds")}
          <input type="checkbox" checked={preferences.quantizeEnd} onChange={event => onPreferencesChange({ ...preferences, quantizeEnd: event.target.checked })} />
        </label>
      </div>, document.body)}
  </div>;
}
