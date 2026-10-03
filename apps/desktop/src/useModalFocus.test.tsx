// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useModalFocus } from "./useModalFocus";

// @ts-expect-error React act test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function Probe({ open = true, onEscape, disabled = false }: { open?: boolean; onEscape?: () => void; disabled?: boolean }) {
  const { dialogRef, onKeyDown } = useModalFocus({ open, onEscape });
  return <div ref={dialogRef} tabIndex={-1} onKeyDown={onKeyDown} role="dialog"><button disabled={disabled}>First</button><button disabled={disabled}>Last</button></div>;
}

describe("useModalFocus", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it("focuses the modal and restores its opener", async () => {
    const opener = document.createElement("button");
    document.body.appendChild(opener);
    opener.focus();
    await act(async () => root.render(<Probe />));
    expect(document.activeElement).toBe(container.querySelector("button"));
    act(() => root.unmount());
    expect(document.activeElement).toBe(opener);
    opener.remove();
  });

  it("does not move focus while closed and consumes Escape without dismissing", async () => {
    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();
    const onEscape = vi.fn();
    await act(async () => root.render(<Probe open={false} onEscape={onEscape} />));
    expect(document.activeElement).toBe(outside);
    await act(async () => root.render(<Probe onEscape={undefined} />));
    const dialog = container.querySelector<HTMLElement>("[role='dialog']")!;
    const globalKeydown = vi.fn();
    window.addEventListener("keydown", globalKeydown);
    const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    await act(async () => dialog.dispatchEvent(escape));
    expect(escape.defaultPrevented).toBe(true);
    expect(globalKeydown).not.toHaveBeenCalled();
    expect(onEscape).not.toHaveBeenCalled();
    window.removeEventListener("keydown", globalKeydown);
    outside.remove();
  });

  it("wraps Tab at both ends of the focusable controls", async () => {
    await act(async () => root.render(<Probe />));
    const controls = container.querySelectorAll<HTMLButtonElement>("button");
    const dialog = container.querySelector<HTMLElement>("[role='dialog']")!;
    const backward = new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true });
    await act(async () => {
      controls[0].focus();
      controls[0].dispatchEvent(backward);
    });
    expect(backward.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(controls[1]);
    const forward = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    await act(async () => {
      controls[1].focus();
      controls[1].dispatchEvent(forward);
    });
    expect(forward.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(controls[0]);
    expect(dialog.contains(document.activeElement)).toBe(true);
  });

  it("keeps focus on the dialog when every control is disabled", async () => {
    await act(async () => root.render(<Probe disabled />));
    const dialog = container.querySelector<HTMLElement>("[role='dialog']")!;
    const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    await act(async () => dialog.dispatchEvent(tab));
    expect(tab.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(dialog);
  });
});
