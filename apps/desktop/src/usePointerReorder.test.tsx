// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { usePointerReorder } from "./usePointerReorder";

// @ts-expect-error React act test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

type Item = { id: string; name: string };

function Harness({ items, busy, onReorder, onOpen }: { items: Item[]; busy: boolean; onReorder: (items: Item[], moved: Item) => void; onOpen: () => void }) {
  const reorder = usePointerReorder({ items, scopeKey: "test-chain", disabled: busy, getId: (item) => item.id, onReorder });
  return <div ref={reorder.containerRef} {...reorder.containerProps}>
    {items.map((item, index) => <div key={`${item.id}-${index}`} data-pointer-reorder-index={index} data-dragging={reorder.draggingIndex === index} data-over={reorder.overIndex === index}>
      <button {...reorder.handleProps(index)} onClick={onOpen}>{item.name}</button>
    </div>)}
  </div>;
}

function pointer(type: string, { id = 1, x = 0, y = 0 }: { id?: number; x?: number; y?: number } = {}) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperties(event, {
    pointerId: { value: id }, clientX: { value: x }, clientY: { value: y },
    isPrimary: { value: true }, button: { value: 0 },
  });
  return event;
}

describe("usePointerReorder", () => {
  let root: ReturnType<typeof createRoot>;
  let container: HTMLDivElement;
  const originalElementFromPoint = document.elementFromPoint;
  let elementAt: (x: number, y: number) => Element | null;
  const items: Item[] = [{ id: "same", name: "first" }, { id: "same", name: "second" }, { id: "third", name: "third" }];
  const onReorder = vi.fn();
  const onOpen = vi.fn();

  function render(overrides: Partial<{ items: Item[]; busy: boolean }> = {}) {
    act(() => root.render(<Harness items={overrides.items ?? items} busy={overrides.busy ?? false} onReorder={onReorder} onOpen={onOpen} />));
  }

  beforeEach(() => {
    onReorder.mockReset(); onOpen.mockReset();
    container = document.createElement("div"); document.body.appendChild(container); root = createRoot(container);
    elementAt = () => null;
    Object.defineProperty(document, "elementFromPoint", { configurable: true, value: (x: number, y: number) => elementAt(x, y) });
  });

  afterEach(() => {
    act(() => root.unmount()); container.remove();
    Object.defineProperty(document, "elementFromPoint", { configurable: true, value: originalElementFromPoint });
  });

  it("captures the pointer, uses the movement threshold, and reorders duplicate IDs by row position", () => {
    render();
    const buttons = container.querySelectorAll<HTMLButtonElement>("button");
    const rows = container.querySelectorAll<HTMLElement>("[data-pointer-reorder-index]");
    const setCapture = vi.fn(); const hasCapture = vi.fn(() => true); const releaseCapture = vi.fn();
    buttons[0]!.setPointerCapture = setCapture; buttons[0]!.hasPointerCapture = hasCapture; buttons[0]!.releasePointerCapture = releaseCapture;
    elementAt = () => rows[1]!;
    act(() => buttons[0]!.dispatchEvent(pointer("pointerdown", { x: 10 })));
    expect(setCapture).toHaveBeenCalledWith(1);
    act(() => container.firstElementChild!.dispatchEvent(pointer("pointermove", { x: 13 })));
    expect(rows[0]!.dataset.dragging).toBe("false");
    act(() => container.firstElementChild!.dispatchEvent(pointer("pointermove", { x: 15 })));
    expect(rows[0]!.dataset.dragging).toBe("true");
    expect(rows[1]!.dataset.over).toBe("true");
    act(() => container.firstElementChild!.dispatchEvent(pointer("pointerup", { x: 15 })));
    expect(releaseCapture).toHaveBeenCalledWith(1);
    expect(onReorder).toHaveBeenCalledTimes(1);
    expect(onReorder.mock.calls[0]![0].map((item: Item) => item.name)).toEqual(["second", "first", "third"]);
    expect(onReorder.mock.calls[0]![1].name).toBe("first");
  });

  it("cancels when busy becomes true during a gesture", () => {
    render();
    const button = container.querySelector("button")!;
    const rows = container.querySelectorAll<HTMLElement>("[data-pointer-reorder-index]");
    elementAt = () => rows[2]!;
    act(() => button.dispatchEvent(pointer("pointerdown")));
    act(() => container.firstElementChild!.dispatchEvent(pointer("pointermove", { x: 8 })));
    render({ busy: true });
    act(() => container.firstElementChild!.dispatchEvent(pointer("pointerup", { x: 8 })));
    expect(onReorder).not.toHaveBeenCalled();
  });

  it("cancels a drop outside the chain and does not open the editor after a drag", () => {
    render();
    const button = container.querySelector("button")!;
    act(() => button.dispatchEvent(pointer("pointerdown")));
    act(() => container.firstElementChild!.dispatchEvent(pointer("pointermove", { x: 8 })));
    elementAt = () => null;
    act(() => container.firstElementChild!.dispatchEvent(pointer("pointerup", { x: 8 })));
    act(() => button.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 })));
    expect(onReorder).not.toHaveBeenCalled();
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("keeps a below-threshold pointer interaction as a normal editor click", () => {
    render();
    const button = container.querySelector("button")!;
    act(() => button.dispatchEvent(pointer("pointerdown")));
    act(() => container.firstElementChild!.dispatchEvent(pointer("pointerup")));
    act(() => button.click());
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(onReorder).not.toHaveBeenCalled();
  });
});

it("allows a fresh pointer click immediately after a cancelled drag", () => {
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host);
  const onOpen = vi.fn();
  const items = [{ id: "one", name: "one" }, { id: "two", name: "two" }];
  try {
    act(() => root.render(<Harness items={items} busy={false} onReorder={() => {}} onOpen={onOpen} />));
    const button = host.querySelector("button")!;
    act(() => button.dispatchEvent(pointer("pointerdown", { x: 0 })));
    act(() => host.firstElementChild!.dispatchEvent(pointer("pointermove", { x: 8 })));
    act(() => host.firstElementChild!.dispatchEvent(pointer("pointerup", { x: 8 })));
    act(() => button.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 })));
    expect(onOpen).not.toHaveBeenCalled();
    act(() => button.dispatchEvent(pointer("pointerdown", { x: 8 })));
    act(() => host.firstElementChild!.dispatchEvent(pointer("pointerup", { x: 8 })));
    act(() => button.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 })));
    expect(onOpen).toHaveBeenCalledTimes(1);
  } finally { act(() => root.unmount()); host.remove(); }
});
