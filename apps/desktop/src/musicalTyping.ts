export const TYPING_KEYS = [
  ["a", 0], ["w", 1], ["s", 2], ["e", 3], ["d", 4], ["f", 5],
  ["t", 6], ["g", 7], ["y", 8], ["h", 9], ["u", 10], ["j", 11],
  ["k", 12], ["o", 13], ["l", 14], ["p", 15], [";", 16], ["'", 17],
] as const;
const offsets = new Map<string, number>(TYPING_KEYS);
function eventKey(event: KeyboardEvent): string {
  if (event.code === "Semicolon") return ";";
  if (event.code === "Quote") return "'";
  if (/^Key[A-Z]$/.test(event.code)) return event.code.slice(3).toLowerCase();
  return event.key.toLowerCase();
}
export function typingInputBlocked(event: KeyboardEvent): boolean {
  return event.isComposing || event.keyCode === 229 || Boolean((event.target as Element | null)?.closest?.(
    'input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="textbox"], [role="dialog"][aria-modal="true"]',
  ));
}
/** One owner per physical press. Release uses the original pitch, never the current octave. */
export class MusicalTyping {
  octave = 4;
  velocity = 96;
  sustain = false;
  private held = new Map<string, number>();
  private sounding = new Set<number>();
  private controls = new Set<string>();
  constructor(private send: (note: number, velocity: number) => void, private changed: () => void = () => {}) {}
  get activeNotes(): ReadonlySet<number> { return this.sounding; }
  press(key: string): void {
    const offset = offsets.get(key);
    if (offset === undefined || this.held.has(key)) return;
    const note = (this.octave + 1) * 12 + offset;
    this.held.set(key, note);
    if (!this.sounding.has(note)) { this.sounding.add(note); this.send(note, this.velocity); }
    this.changed();
  }
  release(key: string): boolean {
    const note = this.held.get(key);
    if (note === undefined) return false;
    this.held.delete(key);
    if (!this.sustain) this.off(note);
    this.changed();
    return true;
  }
  private off(note: number): void { if (this.sounding.delete(note)) this.send(note, 0); }
  releaseAll = (): void => {
    for (const note of this.sounding) this.send(note, 0);
    this.sounding.clear(); this.held.clear(); this.controls.clear(); this.sustain = false; this.changed();
  };
  setOctave(value: number): void {
    this.releaseAll(); this.octave = Math.max(-1, Math.min(8, value)); this.changed();
  }
  setVelocity(value: number): void { this.velocity = Math.max(1, Math.min(127, value)); this.changed(); }
  setSustain(value: boolean): void {
    this.sustain = value;
    if (!value) for (const note of this.sounding) if (![...this.held.values()].includes(note)) this.off(note);
    this.changed();
  }
  down(event: KeyboardEvent): boolean {
    const key = eventKey(event);
    if (typingInputBlocked(event) || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return false;
    if (!offsets.has(key) && !["z", "x", "c", "v", "tab"].includes(key)) return false;
    if (event.repeat || this.controls.has(key)) return true;
    if (offsets.has(key)) this.press(key);
    else {
      if (key === "z" || key === "x") this.setOctave(this.octave + (key === "z" ? -1 : 1));
      if (key === "c" || key === "v") this.setVelocity(this.velocity + (key === "c" ? -8 : 8));
      if (key === "tab") this.setSustain(true);
      this.controls.add(key);
    }
    return true;
  }
  up(event: KeyboardEvent): boolean {
    const key = eventKey(event);
    if (this.release(key)) return true;
    if (!this.controls.delete(key)) return false;
    if (key === "tab") this.setSustain(false);
    return true;
  }
}
export function installMusicalTyping(owner: MusicalTyping, target: Window): () => void {
  let composing = false;
  const startComposition = () => { composing = true; owner.releaseAll(); };
  const endComposition = () => { composing = false; };
  const handle = (event: KeyboardEvent) => {
    if (composing && event.type === "keydown") return;
    if ((event.type === "keydown" ? owner.down(event) : owner.up(event))) {
      event.preventDefault(); event.stopImmediatePropagation();
    }
  };
  const focus = (event: FocusEvent) => {
    if ((event.target as Element | null)?.closest?.('input, textarea, select, [contenteditable], [role="textbox"], [aria-modal="true"]')) owner.releaseAll();
  };
  const hide = () => { if (target.document.hidden) owner.releaseAll(); };
  target.addEventListener("keydown", handle, true); target.addEventListener("keyup", handle, true);
  target.addEventListener("blur", owner.releaseAll); target.addEventListener("compositionstart", startComposition, true);
  target.addEventListener("compositionend", endComposition, true);
  target.addEventListener("focusin", focus); target.document.addEventListener("visibilitychange", hide);
  return () => {
    target.removeEventListener("keydown", handle, true); target.removeEventListener("keyup", handle, true);
    target.removeEventListener("blur", owner.releaseAll); target.removeEventListener("compositionstart", startComposition, true);
    target.removeEventListener("compositionend", endComposition, true);
    target.removeEventListener("focusin", focus); target.document.removeEventListener("visibilitychange", hide); owner.releaseAll();
  };
}
