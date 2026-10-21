// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { OverlayScrollbars, scrollbarMetrics, scrollbarThumbOffset, timelineHorizontalTrackGeometry } from "./OverlayScrollbars";

// @ts-expect-error React act environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const css = readFileSync(resolve(__dirname, "scroll-ux.css"), "utf8");
const sourceCss = [
  "styles.css",
  "acp.css",
  "browser-inspector-ux.css",
  "components/loop-library-ux.css",
  "components/settings-modal.css",
].map((path) => readFileSync(resolve(__dirname, path), "utf8")).join("\n");

describe("scroll and drag affordances", () => {
  it("hides native bars, uses a translucent overlay thumb, and suppresses timeline drag selection", () => {
    expect(`${css}\n${sourceCss}`).not.toMatch(/scrollbar-gutter:\s*stable/);
    expect(css).toContain("scrollbar-width: none");
    expect(css).toContain("::-webkit-scrollbar { display: none; width: 0; height: 0; }");
    expect(`${css}\n${sourceCss}`).not.toMatch(/scrollbar-width:\s*thin|scrollbar-color:/);
    expect(css).toContain("background: rgb(150 150 150 / 68%)");
    expect(css).toContain(".timeline-container, .panel-splitter { user-select: none;");
    expect(css).toContain(".timeline-container input, .timeline-container textarea");
    expect(css).toMatch(/\.timeline-scrollbar\s*\{[^}]*height:\s*0;/s);
  });

  it("maps both axes to a fixed overlay thumb without changing scroll metrics", () => {
    const surface = {
      rect: { left: 100, top: 50, right: 300, bottom: 150 } as DOMRect,
      left: 150,
      top: 100,
      clientWidth: 200,
      clientHeight: 100,
      scrollWidth: 800,
      scrollHeight: 500,
      active: true,
    };
    expect(scrollbarMetrics(surface, "x")).toMatchObject({ trackStart: 100, trackLength: 200, thumbStart: 137.5, thumbLength: 50, scrollOffset: 150 });
    expect(scrollbarMetrics(surface, "y")).toMatchObject({ trackStart: 50, trackLength: 100, thumbStart: 70, thumbLength: 20, scrollOffset: 100 });
    const horizontal = scrollbarMetrics(surface, "x")!;
    expect(scrollbarThumbOffset(horizontal)).toBe(37.5);
    expect(timelineHorizontalTrackGeometry({ bottom: 150 }, { left: 200, width: 200 })).toEqual({ left: 200, top: 142, width: 200 });
  });

  it("pairs a zero-height timeline scroller with its viewport and uses local thumb coordinates", () => {
    const viewport = document.createElement("div");
    viewport.className = "timeline-viewport";
    viewport.style.overflow = "auto";
    const timelineScrollbar = document.createElement("div");
    timelineScrollbar.className = "timeline-scrollbar";
    timelineScrollbar.style.overflowX = "auto";
    viewport.append(timelineScrollbar);
    document.body.append(viewport);

    Object.defineProperties(viewport, {
      clientWidth: { value: 300 }, clientHeight: { value: 100 },
      scrollWidth: { value: 300 }, scrollHeight: { value: 500 }, scrollTop: { value: 100, writable: true },
      getBoundingClientRect: { value: () => ({ left: 100, top: 50, right: 400, bottom: 150, width: 300, height: 100 }) },
    });
    Object.defineProperties(timelineScrollbar, {
      clientWidth: { value: 200 }, clientHeight: { value: 0 },
      scrollWidth: { value: 800 }, scrollHeight: { value: 0 }, scrollLeft: { value: 150, writable: true },
      getBoundingClientRect: { value: () => ({ left: 200, top: 150, right: 400, bottom: 150, width: 200, height: 0 }) },
    });

    const rootElement = document.createElement("div");
    document.body.append(rootElement);
    const root = createRoot(rootElement);
    act(() => root.render(createElement(OverlayScrollbars)));
    act(() => viewport.dispatchEvent(new Event("scroll", { bubbles: false })));

    const horizontalTrack = document.querySelector<HTMLElement>(".overlay-scrollbar-track.horizontal")!;
    const horizontalThumb = horizontalTrack.querySelector<HTMLElement>(".overlay-scrollbar-thumb")!;
    const verticalThumb = document.querySelector<HTMLElement>(".overlay-scrollbar-track.vertical .overlay-scrollbar-thumb")!;
    expect(horizontalTrack.style.left).toBe("200px");
    expect(horizontalTrack.style.top).toBe("142px");
    expect(horizontalTrack.style.width).toBe("200px");
    expect(horizontalThumb.style.left).toBe("37.5px");
    expect(horizontalThumb.style.width).toBe("50px");
    expect(verticalThumb.style.top).toBe("20px");

    const wheel = new WheelEvent("wheel", { deltaY: 40, bubbles: true, cancelable: true });
    act(() => horizontalTrack.dispatchEvent(wheel));
    expect(wheel.defaultPrevented).toBe(true);
    expect(timelineScrollbar.scrollLeft).toBe(190);

    vi.useFakeTimers();
    try {
      const thumb = document.querySelector<HTMLElement>(".overlay-scrollbar-track.horizontal .overlay-scrollbar-thumb")!;
      Object.defineProperty(thumb, "setPointerCapture", { value: vi.fn() });
      const pointerDown = new Event("pointerdown", { bubbles: true, cancelable: true });
      Object.assign(pointerDown, { pointerId: 5, clientX: 272, clientY: 143 });
      act(() => thumb.dispatchEvent(pointerDown));
      act(() => { vi.advanceTimersByTime(1000); });
      expect(document.querySelector<HTMLElement>(".overlay-scrollbar-track.horizontal")!.style.opacity).toBe("1");
      const pointerUp = new Event("pointerup", { bubbles: true });
      Object.assign(pointerUp, { pointerId: 5 });
      act(() => thumb.dispatchEvent(pointerUp));
      act(() => { vi.advanceTimersByTime(851); });
      expect(document.querySelector<HTMLElement>(".overlay-scrollbar-track.horizontal")!.style.opacity).toBe("0");
    } finally {
      vi.useRealTimers();
    }

    act(() => root.unmount());
    rootElement.remove();
    viewport.remove();
  });
});
