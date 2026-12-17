import { useId, useMemo, useState } from "react";
import type { MessageKey } from "../locales/en";
import { useModalFocus } from "../useModalFocus";
import { Icon } from "./Icon";
import { PIANO_NOTE_ACTIONS, pianoNoteShortcut, type PianoNoteAction } from "../pianoNoteShortcuts";
import { CloseButton } from "./CloseButton";

/** Modifier-aware key description. `primary` is ⌘ on macOS and Ctrl elsewhere. */
export interface ShortcutKeys {
  primary?: boolean;
  /** Option on macOS, Alt elsewhere. */
  alt?: boolean;
  shift?: boolean;
  keys: string[];
}

export interface ShortcutEntry {
  id: string;
  label: MessageKey;
  /** Alternative chords for the same action, shown separated by "or". */
  chords: ShortcutKeys[];
}

export interface ShortcutGroup {
  title: MessageKey;
  entries: ShortcutEntry[];
}

/**
 * Keyboard reference for global and focus-scoped actions. Piano note bindings
 * are shared with the piano roll keyboard handler and context menu.
 */
export const SHORTCUT_GROUPS: ShortcutGroup[] = [
  {
    title: "shortcuts.groupTransport",
    entries: [
      { id: "play", label: "shortcuts.space", chords: [{ keys: ["Space"] }] },
      { id: "record", label: "shortcuts.r", chords: [{ keys: ["R"] }] },
      { id: "home", label: "shortcuts.home", chords: [{ keys: ["Home"] }, { keys: ["0"] }] },
      { id: "loop", label: "shortcuts.loop", chords: [{ keys: ["L"] }] },
    ],
  },
  {
    title: "shortcuts.groupEdit",
    entries: [
      { id: "undo", label: "shortcuts.undo", chords: [{ primary: true, keys: ["Z"] }] },
      { id: "redo", label: "shortcuts.redo", chords: [{ primary: true, shift: true, keys: ["Z"] }, { primary: true, keys: ["Y"] }] },
      { id: "selectAllRegions", label: "shortcuts.selectAllRegions", chords: [{ primary: true, keys: ["A"] }] },
      { id: "delete", label: "shortcuts.delete", chords: [{ keys: ["Delete"] }, { keys: ["Backspace"] }] },
      { id: "duplicate", label: "shortcuts.duplicate", chords: [{ primary: true, keys: ["D"] }] },
      { id: "split", label: "shortcuts.split", chords: [{ primary: true, keys: ["E"] }] },
      { id: "mute", label: "shortcuts.mute", chords: [{ keys: ["M"] }] },
    ],
  },
  {
    title: "piano.title",
    entries: [
      { id: "pianoTools", label: "shortcuts.pianoTools", chords: [{ keys: ["D"] }, { keys: ["V"] }] },
      ...(Object.keys(PIANO_NOTE_ACTIONS) as PianoNoteAction[]).map(action => ({
        id: `pianoNote.${action}`,
        label: PIANO_NOTE_ACTIONS[action].label,
        chords: action === "delete" ? [pianoNoteShortcut(action), { keys: ["Delete"] }] : [pianoNoteShortcut(action)],
      })),
      { id: "pianoNote.octave", label: "pianoTidy.transposeOctave", chords: [{ shift: true, keys: ["↑"] }, { shift: true, keys: ["↓"] }] },
    ],
  },
  {
    title: "shortcuts.groupView",
    entries: [
      { id: "zoom", label: "shortcuts.zoom", chords: [{ keys: ["+"] }, { keys: ["−"] }] },
      { id: "zoomVertical", label: "shortcuts.zoomVertical", chords: [{ alt: true, keys: ["="] }, { alt: true, keys: ["−"] }] },
      { id: "fit", label: "shortcuts.fit", chords: [{ shift: true, keys: ["F"] }] },
      { id: "editor", label: "shortcuts.toggleEditor", chords: [{ primary: true, keys: ["J"] }] },
      { id: "browser", label: "shortcuts.browser", chords: [{ primary: true, keys: ["F"] }] },
      { id: "closePanel", label: "shortcuts.closePanel", chords: [{ keys: ["Esc"] }] },
    ],
  },
  {
    title: "shortcuts.groupApp",
    entries: [
      { id: "save", label: "shortcuts.save", chords: [{ primary: true, keys: ["S"] }] },
      { id: "palette", label: "shortcuts.palette", chords: [{ primary: true, keys: ["K"] }] },
      { id: "settings", label: "shortcuts.settings", chords: [{ primary: true, keys: [","] }] },
      { id: "help", label: "shortcuts.help", chords: [{ keys: ["?"] }] },
    ],
  },
];

export function isMacPlatform(platform?: string): boolean {
  const detected = platform ?? (typeof navigator === "undefined" ? "" : navigator.platform);
  return /mac|iphone|ipad|ipod/i.test(detected);
}

/** Key caps for one chord on the current platform, e.g. ["⌘", "⇧", "Z"] or ["Ctrl", "Shift", "Z"]. */
export function chordKeyCaps(chord: ShortcutKeys, mac = isMacPlatform()): string[] {
  const caps: string[] = [];
  if (chord.primary) caps.push(mac ? "⌘" : "Ctrl");
  if (chord.alt) caps.push(mac ? "⌥" : "Alt");
  if (chord.shift) caps.push(mac ? "⇧" : "Shift");
  return [...caps, ...chord.keys];
}

/** Compact single-string form used in tooltips and the command palette. */
export function chordLabel(chord: ShortcutKeys, mac = isMacPlatform()): string {
  return chordKeyCaps(chord, mac).join(mac ? "" : "+");
}

/** Shortcut hint for a documented action, or undefined when it has none. */
export function shortcutHint(id: string, mac = isMacPlatform()): string | undefined {
  for (const group of SHORTCUT_GROUPS) {
    const entry = group.entries.find(candidate => candidate.id === id);
    if (entry) return chordLabel(entry.chords[0], mac);
  }
  return undefined;
}

export interface ShortcutsDialogProps {
  t: (key: MessageKey, vars?: Record<string, string | number>) => string;
  onClose: () => void;
}

/** Grouped, searchable keyboard reference rendered as a modal dialog. */
export function ShortcutsDialog({ t, onClose }: ShortcutsDialogProps) {
  const id = useId();
  const [query, setQuery] = useState("");
  const { dialogRef, onKeyDown } = useModalFocus({ onEscape: onClose });
  const mac = isMacPlatform();
  const groups = useMemo(() => {
    const needle = query.trim().toLocaleLowerCase();
    if (!needle) return SHORTCUT_GROUPS;
    return SHORTCUT_GROUPS
      .map(group => ({
        ...group,
        entries: group.entries.filter(entry =>
          `${t(entry.label)} ${entry.chords.map(chord => chordKeyCaps(chord, mac).join(" ")).join(" ")}`
            .toLocaleLowerCase().includes(needle)),
      }))
      .filter(group => group.entries.length > 0);
  }, [mac, query, t]);

  return (
    <div className="settings-modal-backdrop export-dialog-backdrop" onMouseDown={event => { if (event.target === event.currentTarget) onClose(); }}>
      <div ref={dialogRef} className="settings-modal shortcuts-dialog" role="dialog" aria-modal="true" aria-labelledby={`${id}-title`} tabIndex={-1} onKeyDown={onKeyDown}>
        <div className="modal-header">
          <h2 id={`${id}-title`}>{t("shortcuts.title")}</h2>
          <CloseButton label={t("shortcuts.close")} onClick={onClose} />
        </div>
        <label className="shortcuts-search">
          <Icon name="search" size={14} />
          <input type="search" value={query} onChange={event => setQuery(event.target.value)}
            placeholder={t("shortcuts.search")} aria-label={t("shortcuts.search")} />
        </label>
        <div className="modal-body shortcuts-body">
          {groups.map(group => (
            <section key={group.title} className="shortcuts-group" aria-labelledby={`${id}-${group.title}`}>
              <h3 id={`${id}-${group.title}`}>{t(group.title)}</h3>
              <dl>
                {group.entries.map(entry => (
                  <div className="shortcut-row" key={entry.id}>
                    <dt>{t(entry.label)}</dt>
                    <dd>
                      {entry.chords.map((chord, index) => (
                        <span className="shortcut-chord" key={index}>
                          {index > 0 && <span className="shortcut-or">{t("shortcuts.or")}</span>}
                          {chordKeyCaps(chord, mac).map(cap => <kbd key={cap}>{cap}</kbd>)}
                        </span>
                      ))}
                    </dd>
                  </div>
                ))}
              </dl>
            </section>
          ))}
          {groups.length === 0 && <p className="shortcuts-empty" role="status">{t("palette.noMatches")}</p>}
        </div>
      </div>
    </div>
  );
}
