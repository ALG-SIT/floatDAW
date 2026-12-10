import type { MessageKey } from "./locales/en";

export const PIANO_NOTE_ACTIONS = {
  quantize: { label: "piano.quantize", key: "Q" },
  up: { label: "piano.transposeUp", key: "↑" },
  down: { label: "piano.transposeDown", key: "↓" },
  humanize: { label: "piano.humanize", key: "H", shift: true },
  legato: { label: "piano.legato", key: "L", shift: true },
  duplicate: { label: "shortcuts.duplicate", key: "D", primary: true },
  delete: { label: "piano.delete", key: "Backspace" },
} as const satisfies Record<string, { label: MessageKey; key: string; shift?: boolean; primary?: boolean }>;

export type PianoNoteAction = keyof typeof PIANO_NOTE_ACTIONS;

export function pianoNoteShortcut(action: PianoNoteAction) {
  const binding = PIANO_NOTE_ACTIONS[action];
  return { keys: [binding.key], shift: "shift" in binding, primary: "primary" in binding };
}

export function pianoNoteActionForKey(event: Pick<KeyboardEvent, "key" | "shiftKey" | "metaKey" | "ctrlKey" | "altKey">): PianoNoteAction | undefined {
  if (event.altKey) return;
  const key = ({ ArrowUp: "↑", ArrowDown: "↓", Delete: "Backspace" } as Record<string, string>)[event.key] ?? event.key;
  return (Object.keys(PIANO_NOTE_ACTIONS) as PianoNoteAction[]).find(action => {
    const binding = pianoNoteShortcut(action);
    return binding.keys[0].toLowerCase() === key.toLowerCase()
      && binding.shift === event.shiftKey && binding.primary === (event.metaKey || event.ctrlKey);
  });
}
