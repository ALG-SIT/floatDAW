// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Fader from "./Fader";
import { I18nProvider } from "../i18n";
import { snapDb, unitToDb } from "./dbMapping";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

describe("Fader", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    vi.useFakeTimers();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    window.HTMLElement.prototype.setPointerCapture ??= () => {};
    window.HTMLElement.prototype.releasePointerCapture ??= () => {};
    window.HTMLElement.prototype.hasPointerCapture ??= () => true;
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
    vi.useRealTimers();
  });

  async function renderFader(props: {
    value: number;
    onChange?: (v: number) => void;
    onCommit?: (v: number) => void;
    onCancel?: () => void;
    readoutPosition?: "below" | "above";
  }) {
    const onChange = props.onChange ?? vi.fn();
    const onCommit = props.onCommit ?? vi.fn();
    const onCancel = props.onCancel ?? vi.fn();
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <Fader value={props.value} onChange={onChange} onCommit={onCommit} onCancel={onCancel} readoutPosition={props.readoutPosition} />
        </I18nProvider>,
      );
    });
    // Flush the passive ref-sync effect so valueRef/latest are current.
    await act(async () => {});
    return {
      onChange: onChange as ReturnType<typeof vi.fn>,
      onCommit: onCommit as ReturnType<typeof vi.fn>,
      onCancel: onCancel as ReturnType<typeof vi.fn>,
    };
  }

  function travel(): HTMLElement {
    return container.querySelector(".fader-travel") as HTMLElement;
  }

  it("keeps the gain readout before the slider when positioned above", async () => {
    await renderFader({ value: -6, readoutPosition: "above" });
    const readout = container.querySelector(".fader-value")!;
    expect(readout.compareDocumentPosition(travel()) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(container.querySelector(".fader-readout-above")?.contains(readout)).toBe(true);
    await act(async () => { (readout as HTMLButtonElement).click(); });
    const input = container.querySelector(".fader-value-input")!;
    expect(container.querySelector(".fader-readout-above")?.contains(input)).toBe(true);
    expect(input.compareDocumentPosition(travel()) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
  });

  it("keeps the default gain readout after the slider", async () => {
    await renderFader({ value: -6 });
    const readout = container.querySelector(".fader-value")!;
    expect(travel().compareDocumentPosition(readout) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(container.querySelector(".fader-readout-above")).toBeNull();
  });

  function stubRect(el: HTMLElement, top: number, height: number) {
    el.getBoundingClientRect = () =>
      ({ top, height, left: 0, width: 40, bottom: top + height, right: 40, x: 0, y: top, toJSON: () => ({}) }) as DOMRect;
  }

  function pointer(el: HTMLElement, type: string, clientY: number, shiftKey: boolean) {
    const event = new Event(type, { bubbles: true, cancelable: true }) as Event & {
      button: number;
      clientY: number;
      pointerId: number;
      shiftKey: boolean;
    };
    event.button = 0;
    event.clientY = clientY;
    event.pointerId = 1;
    event.shiftKey = shiftKey;
    el.dispatchEvent(event);
  }

  function focusOut(el: HTMLElement) {
    // React subscribes onBlur via focusout, which bubbles; a plain "blur"
    // event never reaches the handler under jsdom.
    let event: Event;
    try {
      event = new FocusEvent("focusout", { bubbles: true });
    } catch {
      event = new Event("focusout", { bubbles: true });
    }
    el.dispatchEvent(event);
  }

  function wheel(el: HTMLElement, deltaY: number, shiftKey = false) {
    let event: Event;
    try {
      event = new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaY, shiftKey });
    } catch {
      event = new Event("wheel", { bubbles: true, cancelable: true });
      Object.defineProperties(event, {
        deltaY: { value: deltaY },
        shiftKey: { value: shiftKey },
      });
    }
    el.dispatchEvent(event);
  }

  function key(el: HTMLElement, type: string, keyName: string, shiftKey = false) {
    el.dispatchEvent(new KeyboardEvent(type, { key: keyName, shiftKey, bubbles: true, cancelable: true }));
  }

  it("ignores horizontal-only wheel motion", async () => {
    const { onChange, onCommit } = await renderFader({ value: 0 });
    await act(async () => { wheel(travel(), 0); });
    await vi.advanceTimersByTimeAsync(200);
    expect(onChange).not.toHaveBeenCalled();
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("moves to the pointer position on a plain press-drag (absolute, unchanged)", async () => {
    const { onChange } = await renderFader({ value: 0 });
    const el = travel();
    stubRect(el, 0, 200);
    await act(async () => {
      pointer(el, "pointerdown", 100, false);
    });
    const expected = snapDb(unitToDb(0.5), 0.7);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange.mock.calls[0][0]).toBeCloseTo(expected, 5);
  });

  it("commits the dragged value explicitly on pointer release", async () => {
    const { onChange, onCommit } = await renderFader({ value: 0 });
    const el = travel();
    stubRect(el, 0, 200);
    await act(async () => {
      pointer(el, "pointerdown", 100, false);
      pointer(el, "pointermove", 80, false);
      pointer(el, "pointerup", 80, false);
    });
    const expected = snapDb(unitToDb(0.6), 0.7);
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit.mock.calls[0][0]).toBeCloseTo(expected, 5);
    expect(onChange.mock.calls.at(-1)![0]).toBeCloseTo(expected, 5);
  });

  it("commits nothing when a press is released without movement", async () => {
    const { onCommit } = await renderFader({ value: 0 });
    const el = travel();
    stubRect(el, 0, 200);
    await act(async () => {
      pointer(el, "pointerdown", 100, true);
      pointer(el, "pointerup", 100, true);
    });
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("keeps Shift fine-drag direction consistent with the pointer (no inversion)", async () => {
    const { onChange } = await renderFader({ value: 0 });
    const el = travel();
    stubRect(el, 0, 200);
    await act(async () => {
      // A fine press anchors without jumping to the pointer.
      pointer(el, "pointerdown", 100, true);
    });
    expect(onChange).not.toHaveBeenCalled();
    await act(async () => {
      // Moving the pointer up must raise the value, like Knob fine mode.
      pointer(el, "pointermove", 80, true);
    });
    const startRaw = unitToDb(0.5);
    const raw = unitToDb(0.6);
    const expected = snapDb(0 + (raw - startRaw) * 0.15, 0.15);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange.mock.calls[0][0]).toBeGreaterThan(0);
    expect(onChange.mock.calls[0][0]).toBeCloseTo(expected, 5);
  });

  it("accumulates same-frame wheel ticks instead of repeating one delta", async () => {
    const { onChange, onCommit } = await renderFader({ value: 0 });
    const el = travel();
    await act(async () => {
      wheel(el, -100);
      wheel(el, -100);
      wheel(el, -100);
    });
    expect(onChange).toHaveBeenCalledTimes(3);
    const sent = onChange.mock.calls.map((call) => call[0] as number);
    expect(sent[0]).toBeCloseTo(0.5, 5);
    expect(sent[1]).toBeCloseTo(1.0, 5);
    expect(sent[2]).toBeCloseTo(1.5, 5);
    expect(onCommit).not.toHaveBeenCalled();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(120);
    });
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit.mock.calls[0][0]).toBeCloseTo(1.5, 5);
  });

  it("drops a pending wheel commit when a drag starts and is cancelled", async () => {
    const { onCommit, onCancel } = await renderFader({ value: 0 });
    const el = travel();
    stubRect(el, 0, 200);
    await act(async () => {
      wheel(el, -100);
      pointer(el, "pointerdown", 100, false);
      pointer(el, "pointermove", 90, false);
      pointer(el, "pointercancel", 90, false);
    });
    expect(onCancel).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    // The trailing timer must never confirm the abandoned preview.
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("covers a preceding wheel preview with the drag commit (no second commit)", async () => {
    const { onCommit } = await renderFader({ value: 0 });
    const el = travel();
    stubRect(el, 0, 200);
    await act(async () => {
      wheel(el, -100);
      pointer(el, "pointerdown", 100, false);
      pointer(el, "pointermove", 80, false);
      pointer(el, "pointerup", 80, false);
    });
    const expected = snapDb(unitToDb(0.6), 0.7);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit.mock.calls[0][0]).toBeCloseTo(expected, 5);
  });

  it("lets a keyboard gesture supersede a pending wheel preview (single commit)", async () => {
    const { onCommit } = await renderFader({ value: 0 });
    const el = travel();
    await act(async () => {
      wheel(el, -100);
      wheel(el, -100);
      key(el, "keydown", "ArrowUp");
      key(el, "keyup", "ArrowUp");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    // Without the supersede, the trailing wheel timer would fire a second,
    // stale commit (1.0) after the keyboard commit (0.5).
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit.mock.calls[0][0]).toBeCloseTo(0.5, 5);
  });

  it("commits a pending wheel gesture when the strip unmounts mid-gesture", async () => {
    const { onCommit } = await renderFader({ value: 0 });
    const el = travel();
    await act(async () => {
      wheel(el, -100);
    });
    expect(onCommit).not.toHaveBeenCalled();
    await act(async () => {
      root.unmount();
    });
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit.mock.calls[0][0]).toBeCloseTo(0.5, 5);
  });

  it("opens the typed entry on double-click without committing", async () => {
    const { onCommit } = await renderFader({ value: -6 });
    const el = travel();
    await act(async () => {
      el.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    expect(container.querySelector(".fader-value-input")).not.toBeNull();
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("discards a travel click's jump when it turns into a double-click", async () => {
    const { onChange, onCommit, onCancel } = await renderFader({ value: 0 });
    const el = travel();
    stubRect(el, 0, 200);
    await act(async () => {
      // Real event order of a double-click on the travel away from the thumb.
      pointer(el, "pointerdown", 150, false);
      pointer(el, "pointerup", 150, false);
      pointer(el, "pointerdown", 150, false);
      pointer(el, "pointerup", 150, false);
      el.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
    });
    expect(onChange).toHaveBeenCalled(); // the jump was audible
    await vi.advanceTimersByTimeAsync(1000);
    expect(onCommit).not.toHaveBeenCalled();
    expect(onCancel).toHaveBeenCalled();
    expect(container.querySelector(".fader-value-input")).not.toBeNull();
  });

  it("commits a plain travel click once no double-click follows", async () => {
    const { onCommit } = await renderFader({ value: 0 });
    const el = travel();
    stubRect(el, 0, 200);
    await act(async () => {
      pointer(el, "pointerdown", 100, false);
      pointer(el, "pointerup", 100, false);
    });
    expect(onCommit).not.toHaveBeenCalled();
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit.mock.calls[0][0]).toBeCloseTo(snapDb(unitToDb(0.5), 0.7), 5);
  });

  it("moves relative to a grabbed thumb instead of jumping to the pointer", async () => {
    const { onChange, onCommit } = await renderFader({ value: 0 });
    const el = travel();
    stubRect(el, 0, 200);
    stubRect(el.querySelector("span") as HTMLElement, 40, 14);
    await act(async () => { pointer(el, "pointerdown", 47, false); });
    expect(onChange).not.toHaveBeenCalled();
    await act(async () => {
      pointer(el, "pointermove", 67, false);
      pointer(el, "pointerup", 67, false);
    });
    const expected = snapDb(0 + (unitToDb(1 - 67 / 200) - unitToDb(1 - 47 / 200)), .7);
    expect(onChange.mock.calls.at(-1)![0]).toBeCloseTo(expected, 5);
    expect(onCommit).toHaveBeenCalledExactlyOnceWith(onChange.mock.calls.at(-1)![0]);
  });

  it("resets to 0 with an explicit commit on Option/Alt-click", async () => {
    const { onChange, onCommit } = await renderFader({ value: -6 });
    await act(async () => {
      travel().dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, cancelable: true, altKey: true, pointerId: 1 }));
    });
    expect(onChange).toHaveBeenLastCalledWith(0);
    expect(onCommit).toHaveBeenLastCalledWith(0);
  });

  it("exposes slider semantics (focusable, with a spoken value)", async () => {
    await renderFader({ value: 0 });
    const el = travel();
    expect(el.getAttribute("tabindex")).toBe("0");
    expect(el.getAttribute("role")).toBe("slider");
    expect(el.getAttribute("aria-valuetext")).toBe("0.0 dB");
  });

  it("adjusts with Arrow keys and commits once per key release", async () => {
    const { onChange, onCommit } = await renderFader({ value: 0 });
    const el = travel();
    await act(async () => {
      key(el, "keydown", "ArrowUp");
      key(el, "keydown", "ArrowUp");
    });
    expect(onChange).toHaveBeenCalledTimes(2);
    expect(onCommit).not.toHaveBeenCalled();
    await act(async () => {
      key(el, "keyup", "ArrowUp");
    });
    // Same-frame repeats accumulate: 0.5 then 1.0, one commit of the last value.
    expect(onChange.mock.calls[1][0]).toBeCloseTo(1.0, 5);
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit.mock.calls[0][0]).toBeCloseTo(1.0, 5);
  });

  it("cancels a keyboard gesture on Escape without committing", async () => {
    const { onChange, onCommit, onCancel } = await renderFader({ value: 0 });
    const el = travel();
    await act(async () => {
      key(el, "keydown", "ArrowUp");
      key(el, "keydown", "Escape");
    });
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onCancel).toHaveBeenCalledTimes(1);
    await act(async () => {
      key(el, "keyup", "ArrowUp");
    });
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("abandons a typed entry on Escape and never coerces empty input to 0", async () => {
    const { onChange, onCommit, onCancel } = await renderFader({ value: -6 });
    await act(async () => {
      (container.querySelector(".fader-value") as HTMLButtonElement).click();
    });
    const input = container.querySelector(".fader-value-input") as HTMLInputElement;
    expect(input).not.toBeNull();
    input.value = "9.9";
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    expect(container.querySelector(".fader-value-input")).toBeNull();
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onChange).not.toHaveBeenCalled();
    expect(onCommit).not.toHaveBeenCalled();

    // Empty / cleared field: closing commits nothing (previously Number("") === 0).
    await act(async () => {
      (container.querySelector(".fader-value") as HTMLButtonElement).click();
    });
    const second = container.querySelector(".fader-value-input") as HTMLInputElement;
    second.value = "   ";
    await act(async () => {
      focusOut(second);
    });
    expect(onChange).not.toHaveBeenCalled();
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("commits a valid typed value explicitly", async () => {
    const { onChange, onCommit } = await renderFader({ value: -6 });
    await act(async () => {
      (container.querySelector(".fader-value") as HTMLButtonElement).click();
    });
    const input = container.querySelector(".fader-value-input") as HTMLInputElement;
    input.value = "3.5";
    await act(async () => {
      focusOut(input);
    });
    expect(onChange).toHaveBeenLastCalledWith(3.5);
    expect(onCommit).toHaveBeenLastCalledWith(3.5);
  });

  describe("hit area (scale labels are not a control)", () => {
    function stubStrip() {
      const el = travel();
      // strip-bank の実寸: travel 48x202、つまみは x=30..48、目盛りは左側。
      el.getBoundingClientRect = () => ({ top: 0, height: 202, left: 0, width: 48, bottom: 202, right: 48, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
      el.querySelector("span")!.getBoundingClientRect = () => ({ top: 80, height: 35, left: 30, width: 18, bottom: 115, right: 48, x: 30, y: 80, toJSON: () => ({}) }) as DOMRect;
      return el;
    }
    function wheelAt(el: HTMLElement, clientX: number) {
      const event = new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaY: -100, clientX });
      el.dispatchEvent(event);
      return event;
    }
    function pointerAt(el: HTMLElement, clientX: number, clientY: number) {
      const event = new Event("pointerdown", { bubbles: true, cancelable: true }) as Event & { button: number; clientX: number; clientY: number; pointerId: number; shiftKey: boolean };
      Object.assign(event, { button: 0, clientX, clientY, pointerId: 1, shiftKey: false });
      el.dispatchEvent(event);
    }

    it("ignores the wheel over the scale labels and lets the page scroll", async () => {
      const { onChange } = await renderFader({ value: -6 });
      const el = stubStrip();
      let event!: WheelEvent;
      await act(async () => { event = wheelAt(el, 10); });
      expect(onChange).not.toHaveBeenCalled();
      expect(event.defaultPrevented).toBe(false);
    });

    it("still adjusts on the wheel over the rail / thumb", async () => {
      const { onChange } = await renderFader({ value: -6 });
      const el = stubStrip();
      let event!: WheelEvent;
      await act(async () => { event = wheelAt(el, 38); });
      expect(onChange).toHaveBeenCalledTimes(1);
      expect(event.defaultPrevented).toBe(true);
    });

    it("does not start a drag from the scale labels but does from the rail", async () => {
      const { onChange } = await renderFader({ value: -6 });
      const el = stubStrip();
      await act(async () => { pointerAt(el, 10, 40); });
      expect(onChange).not.toHaveBeenCalled();
      await act(async () => { pointerAt(el, 38, 40); });
      expect(onChange).toHaveBeenCalledTimes(1);
    });
  });
});
