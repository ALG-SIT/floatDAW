// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../i18n";
import { AddTrackModal } from "./AddTrackModal";

// @ts-expect-error React act test environment
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
beforeEach(() => { container = document.createElement("div"); document.body.append(container); root = createRoot(container); });
afterEach(() => { act(() => root.unmount()); container.remove(); });
async function mount(onChoose = vi.fn(async () => true), onClose = vi.fn()) {
  await act(async () => root.render(<I18nProvider><AddTrackModal onChoose={onChoose} onClose={onClose} /></I18nProvider>));
  return { onChoose, onClose };
}
it("creates only the chosen track kind and closes after a successful command", async () => {
  const { onChoose, onClose } = await mount();
  await act(async () => container.querySelector<HTMLButtonElement>('[data-testid="add-track-midi-choice"]')!.click());
  expect(onChoose).toHaveBeenCalledWith("midi");
  expect(onClose).toHaveBeenCalledTimes(1);
});
it("retains the choice dialog when creation is rejected", async () => {
  const { onChoose, onClose } = await mount(vi.fn(async () => false));
  await act(async () => container.querySelector<HTMLButtonElement>('[data-testid="add-track-audio-choice"]')!.click());
  expect(onChoose).toHaveBeenCalledWith("audio");
  expect(onClose).not.toHaveBeenCalled();
  expect(container.querySelector('[role="status"]')?.textContent).toContain("Could not add");
  expect(container.querySelector('button:disabled')).toBeNull();
});
it("blocks duplicate creation and Escape while a command is pending", async () => {
  let finish!: (ok: boolean) => void;
  const pending = new Promise<boolean>(resolve => { finish = resolve; });
  const { onChoose, onClose } = await mount(vi.fn(() => pending));
  await act(async () => {
    const button = container.querySelector<HTMLButtonElement>('[data-testid="add-track-audio-choice"]')!;
    button.click(); button.click();
  });
  expect(onChoose).toHaveBeenCalledTimes(1);
  await act(async () => container.querySelector('[role="dialog"]')!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  expect(onClose).not.toHaveBeenCalled();
  await act(async () => finish(true));
  expect(onClose).toHaveBeenCalledTimes(1);
});
