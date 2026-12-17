// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { TransportMeterControl } from "./TransportMeterControl";
import { installTransportSpaceOwner } from "../transportShortcut";
import type { MeterSegment } from "../types";

// @ts-expect-error React act support is enabled by the jsdom test environment.
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const base = { id: "origin", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } };
const changed = { id: "later", start_beat: 2_880_000, time_signature: { numerator: 7, denominator: 8, beat_groups: [2, 2, 3] } };
let root: ReturnType<typeof createRoot> | undefined;
let container: HTMLDivElement | undefined;
afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = undefined;
  container = undefined;
});

function setup(segment = base) {
  container = document.body.appendChild(document.createElement("div"));
  root = createRoot(container);
  const onCommit = vi.fn();
  const render = (value: MeterSegment, revision: number) =>
    act(() => root!.render(<TransportMeterControl segment={value} revision={revision} disabled={false} onCommit={onCommit} />));
  render(segment, 3);
  return { onCommit, render, trigger: container.querySelector("button")! };
}
const items = () => Array.from(document.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]'));
const click = (node: HTMLElement) => act(() => node.click());
const key = (node: EventTarget, value: string) => act(() => { node.dispatchEvent(new KeyboardEvent("keydown", { key: value, bubbles: true, cancelable: true })); });
function fill(node: HTMLInputElement | HTMLSelectElement, value: string) {
  act(() => {
    const proto = node instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(node, value);
    node.dispatchEvent(new Event(node instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}

it("leaves Space on a time signature preset to the menu", () => {
  const { trigger } = setup();
  const toggle = vi.fn();
  const uninstall = installTransportSpaceOwner(window, toggle);
  try {
    click(trigger);
    key(items()[1], " ");
    expect(toggle).not.toHaveBeenCalled();
  } finally { uninstall(); }
});

it("keeps the number and label in one arrowless trigger; focuses the selected preset", () => {
  const { trigger, onCommit } = setup();
  expect(Array.from(trigger.children, child => child.textContent)).toEqual(["4/4", "Meter"]);
  expect(trigger.querySelector("svg")).toBeNull();
  click(trigger);
  expect(items().map(item => item.textContent)).toEqual(["3/4", "4/4", "5/4", "6/8", "7/8", "12/8", "Custom…"]);
  expect(items().filter(item => item.getAttribute("aria-checked") === "true")).toEqual([items()[1]]);
  expect(document.activeElement).toBe(items()[1]);
  key(items()[1], "ArrowDown");
  expect(document.activeElement).toBe(items()[2]);
  click(items()[3]);
  expect(onCommit).toHaveBeenCalledExactlyOnceWith({ kind: "set_meter_change_value", payload: { id: "origin", numerator: 6, denominator: 8, beat_groups: [] } }, 3);
  expect(document.activeElement).toBe(trigger);
});

it("keeps invalid drafts open, then commits normalized groups on outside click", () => {
  const { trigger, onCommit } = setup();
  click(trigger);
  click(items().at(-1)!);
  const num = document.querySelector<HTMLInputElement>('input[type="number"]')!;
  const den = document.querySelector<HTMLSelectElement>(".transport-meter-popup select")!;
  const group = document.querySelector<HTMLInputElement>(".transport-meter-popup input:not([type])")!;
  const outside = document.querySelector<HTMLElement>(".transport-meter-dismiss")!;
  expect(document.activeElement).toBe(num);
  fill(num, "33");
  key(num, "Enter");
  expect(num.getAttribute("aria-invalid")).toBe("true");
  fill(num, "7");
  fill(den, "8");
  fill(group, "2+3");
  click(outside);
  expect(group.getAttribute("aria-invalid")).toBe("true");
  expect(document.activeElement).toBe(group);
  expect(onCommit).not.toHaveBeenCalled();
  fill(group, " 2 ＋ 2 + 3 ");
  click(outside);
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(onCommit).toHaveBeenCalledExactlyOnceWith({ kind: "set_meter_change_value", payload: { id: "origin", numerator: 7, denominator: 8, beat_groups: [2, 2, 3] } }, 3);
});

it("cancels with Escape and keeps the opening target and revision on Enter", () => {
  const { trigger, render, onCommit } = setup(changed);
  click(trigger);
  expect(items().at(-1)?.getAttribute("aria-checked")).toBe("true");
  click(items().at(-1)!);
  const input = () => document.querySelector<HTMLInputElement>(".transport-meter-popup input:not([type])")!;
  expect(input().value).toBe("2+2+3");
  fill(input(), "3+2+2");
  key(input(), "Escape");
  expect(onCommit).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(trigger);
  click(trigger);
  click(items().at(-1)!);
  fill(input(), "3+2+2");
  render(base, 4);
  key(input(), "Enter");
  expect(onCommit).toHaveBeenCalledExactlyOnceWith({ kind: "set_meter_change_value", payload: { id: "later", numerator: 7, denominator: 8, beat_groups: [3, 2, 2] } }, 3);
});
