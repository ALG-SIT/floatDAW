// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { PanelSplitter } from "./PanelSplitter";

// @ts-expect-error React act environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

describe("PanelSplitter", () => {
  for (const [orientation, reverse, start, end, expected] of [
    ["horizontal", false, 501, 481, 300],
    ["vertical", false, 101, 121, 300],
    ["vertical", true, 901, 881, 300],
  ] as const) {
    it(`preserves the grab offset for ${orientation} reverse=${reverse} and stops on cancel`, () => {
      const container = document.createElement("div");
      document.body.append(container);
      const root = createRoot(container);
      const onResize = vi.fn();
      act(() => root.render(<PanelSplitter orientation={orientation} reverse={reverse} value={280}
        min={150} max={600} label="Resize" onKeyDown={() => {}} onResize={onResize} />));
      const splitter = container.firstElementChild as HTMLElement;
      splitter.setPointerCapture = vi.fn();
      const dispatch = (type: string, coordinate: number) => act(() => {
        const event = new MouseEvent(type, { bubbles: true, button: 0, clientX: coordinate, clientY: coordinate });
        Object.defineProperty(event, "pointerId", { value: 7 });
        splitter.dispatchEvent(event);
      });
      dispatch("pointerdown", start);
      expect(onResize).not.toHaveBeenCalled();
      dispatch("pointermove", start);
      expect(onResize).not.toHaveBeenCalled();
      dispatch("pointermove", end);
      expect(onResize).toHaveBeenLastCalledWith(expected);
      dispatch("pointercancel", end);
      onResize.mockClear();
      dispatch("pointermove", end + 30);
      expect(onResize).not.toHaveBeenCalled();
      act(() => root.unmount());
      container.remove();
    });
  }
});
