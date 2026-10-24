// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { installTransportSpaceOwner, shouldToggleTransportOnKey, type TransportKeyEventLike } from "./transportShortcut";

const ev = (over: Partial<TransportKeyEventLike> = {}): TransportKeyEventLike => ({
  code: "Space", key: " ", keyCode: 32, repeat: false, isComposing: false, defaultPrevented: false,
  metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, target: document.body, ...over,
});

describe("shouldToggleTransportOnKey", () => {
  it("accepts a plain Space on non-text targets", () => {
    expect(shouldToggleTransportOnKey(ev())).toBe(true);
    const range = document.createElement("input"); range.type = "range";
    expect(shouldToggleTransportOnKey(ev({ target: range }))).toBe(true);
  });
  it("never takes Space from text entry", () => {
    for (const tag of ["input", "textarea", "select"]) {
      expect(shouldToggleTransportOnKey(ev({ target: document.createElement(tag) }))).toBe(false);
    }
    const editable = document.createElement("div"); editable.setAttribute("contenteditable", "true");
    const inner = document.createElement("span"); editable.append(inner);
    expect(shouldToggleTransportOnKey(ev({ target: inner }))).toBe(false);
    const box = document.createElement("div"); box.setAttribute("role", "textbox");
    expect(shouldToggleTransportOnKey(ev({ target: box }))).toBe(false);
  });
  it("rejects repeat, IME, modifiers and already-consumed events", () => {
    expect(shouldToggleTransportOnKey(ev({ repeat: true }))).toBe(false);
    expect(shouldToggleTransportOnKey(ev({ isComposing: true }))).toBe(false);
    expect(shouldToggleTransportOnKey(ev({ keyCode: 229 }))).toBe(false);
    expect(shouldToggleTransportOnKey(ev({ defaultPrevented: true }))).toBe(false);
    for (const m of ["metaKey", "ctrlKey", "altKey", "shiftKey"] as const) {
      expect(shouldToggleTransportOnKey(ev({ [m]: true }))).toBe(false);
    }
    expect(shouldToggleTransportOnKey(ev({ code: "KeyA", key: "a" }))).toBe(false);
  });
});

describe("installTransportSpaceOwner", () => {
  const press = (el: Element, init: KeyboardEventInit = {}) => {
    const down = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "Space", key: " ", ...init });
    el.dispatchEvent(down);
    el.dispatchEvent(new KeyboardEvent("keyup", { bubbles: true, cancelable: true, code: "Space", key: " " }));
    return down;
  };
  const tick = () => new Promise(resolve => setTimeout(resolve, 5));

  it("reaches the owner through a child stopPropagation and never merges distinct presses", async () => {
    const calls: number[] = [];
    const stop = installTransportSpaceOwner(window, () => calls.push(1));
    const child = document.createElement("div"); document.body.append(child);
    child.addEventListener("keydown", e => e.stopPropagation());
    press(child); press(child); press(child);
    await tick();
    expect(calls).toHaveLength(3);
    stop(); child.remove();
  });
  it("respects data-space-owner, text entry, repeat and a Space already consumed upstream", async () => {
    const calls: number[] = [];
    const stop = installTransportSpaceOwner(window, () => calls.push(1));
    const button = document.createElement("button"); button.setAttribute("data-space-owner", ""); document.body.append(button);
    press(button);
    const input = document.createElement("input"); document.body.append(input);
    press(input);
    const held = press(document.body, { repeat: true });
    await tick();
    expect(calls).toHaveLength(0);
    expect(held.defaultPrevented).toBe(true);
    stop(); button.remove(); input.remove();
  });
  it("suppresses keyup activation only after an owned keydown", async () => {
    const stop = installTransportSpaceOwner(window, () => undefined);
    const down = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "Space", key: " " });
    document.body.dispatchEvent(down);
    expect(down.defaultPrevented).toBe(true);
    const up = new KeyboardEvent("keyup", { bubbles: true, cancelable: true, code: "Space", key: " " });
    document.body.dispatchEvent(up);
    expect(up.defaultPrevented).toBe(true);
    stop();
  });
});
