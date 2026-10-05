// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { CloseButton } from "./CloseButton";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("CloseButton", () => {
  let container: HTMLDivElement;
  let root: Root;
  beforeEach(() => { container = document.createElement("div"); document.body.append(container); root = createRoot(container); });
  afterEach(() => { act(() => root.unmount()); container.remove(); });

  it("renders an x icon button with label and title and fires onClick", () => {
    const onClick = vi.fn();
    act(() => root.render(<CloseButton label="Close" onClick={onClick} />));
    const button = container.querySelector("button")!;
    expect(button.getAttribute("aria-label")).toBe("Close");
    expect(button.title).toBe("Close");
    expect(button.type).toBe("button");
    expect(button.querySelector('[data-icon="close"]')).not.toBeNull();
    act(() => button.click());
    expect(onClick).toHaveBeenCalledTimes(1);
  });

  it("supports the small variant and disabled state", () => {
    const onClick = vi.fn();
    act(() => root.render(<CloseButton label="Dismiss" size="sm" disabled onClick={onClick} />));
    const button = container.querySelector("button")!;
    expect(button.classList.contains("close-button-sm")).toBe(true);
    expect(button.disabled).toBe(true);
    act(() => button.click());
    expect(onClick).not.toHaveBeenCalled();
  });
});
