// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { installMusicalTyping, MusicalTyping, TYPING_KEYS } from "./musicalTyping";
const key = (value: string, init: KeyboardEventInit = {}) => new KeyboardEvent("keydown", { key: value, bubbles: true, cancelable: true, ...init });
describe("Musical Typing", () => {
  it("maps all 18 chromatic pitches from C4 and releases chords once", () => {
    const send = vi.fn(), owner = new MusicalTyping(send);
    for (const [key, offset] of TYPING_KEYS) { owner.down(keyEvent(key)); expect(send).toHaveBeenLastCalledWith(60 + offset, 96); }
    expect(owner.activeNotes.size).toBe(18);
    for (const [key] of TYPING_KEYS) owner.up(keyEvent(key));
    expect(send).toHaveBeenCalledTimes(36); expect(owner.activeNotes.size).toBe(0);
  });
  it("releases physical punctuation keys even if Shift changes their keyup value", () => {
    const send = vi.fn(), owner = new MusicalTyping(send);
    owner.down(key(";", { code: "Semicolon" })); owner.up(key(":", { code: "Semicolon", shiftKey: true }));
    expect(send.mock.calls).toEqual([[76, 96], [76, 0]]);
  });
  it("suppresses composition events even if a browser omits isComposing", () => {
    const send = vi.fn(), owner = new MusicalTyping(send), cleanup = installMusicalTyping(owner, window);
    window.dispatchEvent(new Event("compositionstart")); window.dispatchEvent(key("a")); expect(send).not.toHaveBeenCalled();
    window.dispatchEvent(new Event("compositionend")); window.dispatchEvent(key("a")); expect(send).toHaveBeenCalledWith(60, 96); cleanup();
  });
  it("suppresses repeated keydowns including duplicate non-repeat events", () => {
    const send = vi.fn(), owner = new MusicalTyping(send);
    owner.down(key("a")); owner.down(key("a")); owner.down(key("a", { repeat: true }));
    expect(send).toHaveBeenCalledTimes(1); owner.up(key("a")); expect(send).toHaveBeenCalledTimes(2);
  });
  it("clamps octave and velocity and does not repeat control changes", () => {
    const owner = new MusicalTyping(vi.fn());
    owner.down(key("x")); owner.down(key("x", { repeat: true })); expect(owner.octave).toBe(5);
    owner.down(key("c")); expect(owner.velocity).toBe(88);
    owner.up(key("c")); owner.down(key("v")); expect(owner.velocity).toBe(96);
    owner.setOctave(-100); expect(owner.octave).toBe(-1); owner.setOctave(100); expect(owner.octave).toBe(8);
    owner.setVelocity(-100); expect(owner.velocity).toBe(1); owner.setVelocity(1000); expect(owner.velocity).toBe(127);
  });
  it("releases the old pitch immediately when octave changes while held", () => {
    const send = vi.fn(), owner = new MusicalTyping(send);
    owner.down(key("a")); owner.down(key("x")); owner.up(key("a"));
    expect(send.mock.calls).toEqual([[60, 96], [60, 0]]);
  });
  it("holds released notes until Tab is released", () => {
    const send = vi.fn(), owner = new MusicalTyping(send);
    owner.down(key("Tab")); owner.down(key("a")); owner.up(key("a")); expect(send).toHaveBeenCalledTimes(1);
    owner.up(key("Tab")); expect(send.mock.calls).toEqual([[60, 96], [60, 0]]);
  });
  it.each(["input", "textarea", "select", "div"])("passes through editable %s", tag => {
    const node = document.createElement(tag); if (tag === "div") node.setAttribute("contenteditable", "true");
    document.body.append(node); const send = vi.fn(); const cleanup = installMusicalTyping(new MusicalTyping(send), window);
    const event = key("a"); node.dispatchEvent(event); expect(send).not.toHaveBeenCalled(); expect(event.defaultPrevented).toBe(false);
    cleanup(); node.remove();
  });
  it("passes through modifiers, IME, Space, and unrelated keys", () => {
    const owner = new MusicalTyping(vi.fn());
    for (const event of [key("a", { isComposing: true }), key("a", { metaKey: true }), key("a", { ctrlKey: true }), key("a", { altKey: true }), key(" "), key("r")]) expect(owner.down(event)).toBe(false);
  });
  it.each(["blur", "compositionstart", "cleanup"])("releases sustained chords on %s", reason => {
    const send = vi.fn(), owner = new MusicalTyping(send), cleanup = installMusicalTyping(owner, window);
    window.dispatchEvent(key("a")); window.dispatchEvent(key("s")); window.dispatchEvent(key("Tab"));
    if (reason === "cleanup") cleanup(); else window.dispatchEvent(new Event(reason));
    expect(send.mock.calls).toEqual([[60, 96], [62, 96], [60, 0], [62, 0]]); cleanup(); expect(send).toHaveBeenCalledTimes(4);
  });
  it("consumes letter keys before child shortcut listeners but leaves Space alone", () => {
    const send = vi.fn(), child = document.createElement("button"), global = vi.fn(); document.body.append(child);
    child.addEventListener("keydown", global); const cleanup = installMusicalTyping(new MusicalTyping(send), window);
    child.dispatchEvent(key("l")); expect(global).not.toHaveBeenCalled(); child.dispatchEvent(key(" ")); expect(global).toHaveBeenCalledTimes(1);
    cleanup(); child.remove();
  });
});
function keyEvent(value: string) { return key(value); }
