// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { CommandPalette, type PaletteCommand } from "./CommandPalette";

// @ts-expect-error React act test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

describe("CommandPalette", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;
  const firstAction = vi.fn();
  const secondAction = vi.fn();
  const commands: PaletteCommand[] = [
    { label: "Add audio track", icon: "audio", meta: "Command", action: firstAction },
    { label: "Save project", icon: "save", meta: "Command", action: secondAction },
  ];
  const onClose = vi.fn();

  const renderPalette = async () => {
    await act(async () => root.render(
      <CommandPalette
        commands={commands}
        title="Available commands"
        searchPlaceholder="Search commands"
        emptyMessage="No matching commands"
        clearLabel="Clear search"
        escapeLabel="ESC"
        onClose={onClose}
      />,
    ));
  };

  beforeEach(() => {
    firstAction.mockReset();
    secondAction.mockReset();
    onClose.mockReset();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it("filters commands and supports Arrow, Home, End, and Enter", async () => {
    await renderPalette();
    const input = container.querySelector<HTMLInputElement>("input")!;
    const option = (index: number) => container.querySelector(`[role='option'][id$='option-${index}']`);
    expect(option(0)?.getAttribute("aria-selected")).toBe("true");

    await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
    expect(option(1)?.getAttribute("aria-selected")).toBe("true");
    await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Home", bubbles: true })));
    expect(option(0)?.getAttribute("aria-selected")).toBe("true");
    await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true })));
    expect(option(1)?.getAttribute("aria-selected")).toBe("true");
    await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })));
    expect(secondAction).toHaveBeenCalledOnce();
    expect(onClose).toHaveBeenCalledOnce();
  });

  it.each(["Enter", "ArrowDown", "ArrowUp", "Home", "End"])("leaves composing %s to the IME", async (key) => {
    await renderPalette();
    const input = container.querySelector<HTMLInputElement>("input")!;
    // Start from the second item so Home and Arrow keys have observable effects.
    await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true })));
    await act(async () => input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true })));
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    await act(async () => input.dispatchEvent(event));
    expect(firstAction).not.toHaveBeenCalled();
    expect(secondAction).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(input.getAttribute("aria-activedescendant")).toMatch(/option-1$/);
    expect(event.defaultPrevented).toBe(false);
  });

  it.each([13, 229])("ignores Safari's compositionend-before-Enter (%s) and its repeats", async (keyCode) => {
    await renderPalette();
    const input = container.querySelector<HTMLInputElement>("input")!;
    await act(async () => {
      input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
      input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode, bubbles: true }));
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true }));
    });
    expect(firstAction).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", bubbles: true }));
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(firstAction).toHaveBeenCalledOnce();
    expect(onClose).toHaveBeenCalledOnce();
  });

  it.each([" ", "ArrowDown", "ArrowUp", "1"].flatMap(key => [
    { key, isComposing: true },
    { key, isComposing: false, keyCode: 229 },
    { key, isComposing: false, keyCode: 0 },
  ]))("keeps Safari confirmation guarded after IME candidate navigation %j", async (signal) => {
    vi.useFakeTimers();
    try {
      await renderPalette();
      const input = container.querySelector<HTMLInputElement>("input")!;
      const candidate = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...signal });
      const confirmation = new KeyboardEvent("keydown", {
        key: "Enter", isComposing: false, keyCode: 13, bubbles: true, cancelable: true,
      });
      await act(async () => {
        input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
        input.dispatchEvent(candidate);
        input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
        input.dispatchEvent(confirmation);
      });
      expect(firstAction).not.toHaveBeenCalled();
      expect(secondAction).not.toHaveBeenCalled();
      expect(onClose).not.toHaveBeenCalled();
      expect(input.getAttribute("aria-activedescendant")).toMatch(/option-0$/);
      expect(candidate.defaultPrevented).toBe(false);
      expect(confirmation.defaultPrevented).toBe(false);
      await act(async () => {
        input.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", bubbles: true }));
        input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", isComposing: false, keyCode: 13, bubbles: true }));
      });
      expect(firstAction).toHaveBeenCalledOnce();
      expect(onClose).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(["Enter", "ArrowDown", "ArrowUp", "Home", "End"].flatMap(key => [
    { key, isComposing: true }, { key, keyCode: 229 },
  ]))("respects native IME keyboard signals %j", async (signal) => {
    await renderPalette();
    const input = container.querySelector<HTMLInputElement>("input")!;
    const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...signal });
    await act(async () => input.dispatchEvent(event));
    expect(firstAction).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
  });

  it.each(["keyup-before-end", "end-before-keyup", "shift-enter"])("allows the next physical Enter after IME confirmation (%s)", async (ordering) => {
    await renderPalette();
    const input = container.querySelector<HTMLInputElement>("input")!;
    await act(async () => {
      input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", shiftKey: ordering === "shift-enter", isComposing: true, bubbles: true }));
    });
    expect(firstAction).not.toHaveBeenCalled();
    await act(async () => {
      if (ordering === "keyup-before-end") input.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", bubbles: true }));
      input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
      if (ordering !== "keyup-before-end") input.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", bubbles: true }));
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(firstAction).toHaveBeenCalledOnce();
  });

  it.each(["timeout", "pointer", "pointer-before-end", "Escape"])("does not swallow deliberate Enter after non-Enter IME completion (%s)", async (completion) => {
    vi.useFakeTimers();
    try {
      await renderPalette();
      const input = container.querySelector<HTMLInputElement>("input")!;
      await act(async () => {
        input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
        if (completion === "Escape") input.dispatchEvent(new KeyboardEvent("keydown", { key: completion, isComposing: true, bubbles: true }));
        if (completion === "pointer-before-end") input.dispatchEvent(new Event("pointerdown", { bubbles: true }));
        input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
        if (completion === "pointer") input.dispatchEvent(new Event("pointerdown", { bubbles: true }));
        if (completion === "timeout") vi.advanceTimersByTime(100);
      });
      expect(onClose).not.toHaveBeenCalled();
      await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
      expect(firstAction).toHaveBeenCalledOnce();
      expect(onClose).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  it("searches normally and executes the matching command", async () => {
    await renderPalette();
    const input = container.querySelector<HTMLInputElement>("input")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, "save");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(container.querySelectorAll("[role='option']")).toHaveLength(1);
    expect(container.querySelector("[role='option']")?.textContent).toContain("Save project");
    await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
    expect(secondAction).toHaveBeenCalledOnce();
  });

  it("shows a no-match state and lets the user clear the query", async () => {
    await renderPalette();
    const input = container.querySelector<HTMLInputElement>("input")!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
      setter?.call(input, "no such command");
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(container.querySelector("[role='option']")).toBeNull();
    expect(container.querySelector("[role='status']")?.textContent).toBe("No matching commands");
    await act(async () => container.querySelector<HTMLButtonElement>("button[aria-label='Clear search']")?.click());
    expect(input.value).toBe("");
    expect(container.querySelectorAll("[role='option']")).toHaveLength(2);
  });

  it("closes on Escape and outside click without leaking Escape to global shortcuts", async () => {
    await renderPalette();
    const globalKeydown = vi.fn();
    window.addEventListener("keydown", globalKeydown);
    const input = container.querySelector<HTMLInputElement>("input")!;
    await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })));
    expect(onClose).toHaveBeenCalledOnce();
    expect(globalKeydown).not.toHaveBeenCalled();
    const backdrop = container.querySelector<HTMLDivElement>("[data-testid='command-palette-backdrop']")!;
    await act(async () => backdrop.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })));
    expect(onClose).toHaveBeenCalledTimes(2);
    window.removeEventListener("keydown", globalKeydown);
  });

  it("restores focus to the opener when the dialog unmounts", async () => {
    const opener = document.createElement("button");
    document.body.appendChild(opener);
    opener.focus();
    await renderPalette();
    expect(document.activeElement).toBe(container.querySelector("input"));
    act(() => root.unmount());
    expect(document.activeElement).toBe(opener);
    opener.remove();
  });

  it("contains Tab and transport Space shortcuts inside the dialog", async () => {
    await renderPalette();
    const globalKeydown = vi.fn();
    window.addEventListener("keydown", globalKeydown);
    const input = container.querySelector<HTMLInputElement>("input")!;
    const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    await act(async () => input.dispatchEvent(tab));
    expect(tab.defaultPrevented).toBe(true);
    const space = new KeyboardEvent("keydown", { key: " ", code: "Space", bubbles: true, cancelable: true });
    await act(async () => input.dispatchEvent(space));
    expect(globalKeydown).not.toHaveBeenCalled();
    window.removeEventListener("keydown", globalKeydown);
  });
});
