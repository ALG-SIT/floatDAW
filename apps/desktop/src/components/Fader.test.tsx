// @vitest-environment jsdom
import React, { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it } from "vitest";
import Fader from "./Fader";
import { I18nProvider } from "../i18n";

/**
 * Mirrors App's mixer wiring: the parent keeps the in-gesture draft in React state and its
 * commit handler falls back to that draft when the fader does not pass a value.
 */
function Harness({ committed, initial }: { committed: number[]; initial: number }) {
  const [draft, setDraft] = useState(initial);
  return (
    <Fader
      value={draft}
      onChange={setDraft}
      onCommit={(value?: number) => committed.push(value ?? draft)}
    />
  );
}

let root: ReturnType<typeof createRoot> | null = null;
afterEach(async () => {
  if (root) await act(async () => root!.unmount());
  root = null;
  document.body.innerHTML = "";
});

async function mount(committed: number[], initial: number) {
  const host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root!.render(<I18nProvider initialLanguage="en"><Harness committed={committed} initial={initial} /></I18nProvider>));
  return host.querySelector<HTMLElement>(".fader-travel")!;
}

it("commits the reset value on double-click, not the value from the previous render", async () => {
  const committed: number[] = [];
  const travel = await mount(committed, -10);
  await act(async () => {
    travel.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    await Promise.resolve();
  });
  expect(committed).toEqual([0]);
});

it("commits the wheel-adjusted value and cancels native scrolling", async () => {
  const committed: number[] = [];
  const travel = await mount(committed, -10);
  const wheel = new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaY: -1 });
  await act(async () => {
    travel.dispatchEvent(wheel);
    await Promise.resolve();
  });
  expect(wheel.defaultPrevented).toBe(true);
  expect(committed).toHaveLength(1);
  expect(committed[0]).toBeGreaterThan(-10);
});

it("does not commit 0 dB when the typed value is cleared", async () => {
  const committed: number[] = [];
  await mount(committed, -10);
  const button = document.querySelector<HTMLButtonElement>(".fader-value")!;
  await act(async () => button.click());
  const input = document.querySelector<HTMLInputElement>(".fader-value-input")!;
  input.value = "";
  await act(async () => {
    input.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
    await Promise.resolve();
  });
  expect(committed).toEqual([]);
  expect(document.querySelector(".fader-value-input")).toBeNull();
});
