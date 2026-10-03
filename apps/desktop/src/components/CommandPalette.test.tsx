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
