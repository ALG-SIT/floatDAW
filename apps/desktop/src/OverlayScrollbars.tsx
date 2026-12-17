import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { useI18n } from "./i18n";

const HIDE_AFTER_MS = 850;
const THUMB_MIN_PX = 20;
const TRACK_EDGE_PX = 8;

interface Surface {
  element: HTMLElement;
  rect: DOMRect;
  left: number;
  top: number;
  clientWidth: number;
  clientHeight: number;
  scrollWidth: number;
  scrollHeight: number;
  horizontalElement?: HTMLElement;
  horizontalRect?: DOMRect;
  horizontalLeft?: number;
  horizontalClientWidth?: number;
  horizontalScrollWidth?: number;
  active: boolean;
}

interface DragState {
  axis: "x" | "y";
  pointer: number;
  coordinate: number;
  scrollOffset: number;
}

interface AxisMetrics {
  axis: "x" | "y";
  trackStart: number;
  trackLength: number;
  thumbStart: number;
  thumbLength: number;
  maxScroll: number;
  scrollOffset: number;
}

type ScrollbarSurfaceMetrics = Pick<Surface, "rect" | "left" | "top" | "clientWidth" | "clientHeight" | "scrollWidth" | "scrollHeight">
  & Partial<Pick<Surface, "horizontalRect" | "horizontalLeft" | "horizontalClientWidth" | "horizontalScrollWidth">>;

export function scrollbarMetrics(surface: ScrollbarSurfaceMetrics, axis: "x" | "y"): AxisMetrics | null {
  const horizontal = axis === "x";
  const client = horizontal ? surface.horizontalClientWidth ?? surface.clientWidth : surface.clientHeight;
  const total = horizontal ? surface.horizontalScrollWidth ?? surface.scrollWidth : surface.scrollHeight;
  if (client <= 0 || total <= client) return null;

  const trackStart = horizontal ? (surface.horizontalRect ?? surface.rect).left : surface.rect.top;
  const trackLength = horizontal
    ? client
    : Math.max(0, surface.clientHeight || window.innerHeight);
  if (trackLength <= 0) return null;
  const maxScroll = total - client;
  const scrollOffset = Math.max(0, Math.min(maxScroll, horizontal ? surface.horizontalLeft ?? surface.left : surface.top));
  const thumbLength = Math.min(trackLength, Math.max(THUMB_MIN_PX, trackLength * client / total));
  const thumbStart = trackStart + (trackLength - thumbLength) * scrollOffset / maxScroll;
  return { axis, trackStart, trackLength, thumbStart, thumbLength, maxScroll, scrollOffset };
}

export function timelineHorizontalTrackGeometry(viewport: Pick<DOMRect, "bottom">, horizontal: Pick<DOMRect, "left" | "width">) {
  return { left: horizontal.left, top: Math.max(0, viewport.bottom - TRACK_EDGE_PX), width: horizontal.width };
}

export function scrollbarThumbOffset(metrics: AxisMetrics): number {
  return metrics.thumbStart - metrics.trackStart;
}

function asElement(target: EventTarget | null): HTMLElement | null {
  if (target instanceof HTMLElement) return target;
  if (target === document || target === document.documentElement || target === document.body) return document.documentElement;
  return null;
}

function captureSurface(element: HTMLElement, active: boolean): Surface | null {
  if (!element.isConnected) return null;
  const timelineScrollbar = element.classList.contains("timeline-scrollbar") ? element : null;
  const scrollElement = timelineScrollbar?.closest<HTMLElement>(".timeline-viewport") ?? element;
  if (!scrollElement.isConnected) return null;
  const rect = scrollElement.getBoundingClientRect();
  const pairedHorizontal = timelineScrollbar ?? scrollElement.querySelector<HTMLElement>(".timeline-scrollbar") ?? undefined;
  const horizontalRect = pairedHorizontal?.getBoundingClientRect();
  const isRoot = element === document.documentElement || element === document.body;
  const clientWidth = isRoot ? window.innerWidth : scrollElement.clientWidth;
  const clientHeight = isRoot ? window.innerHeight : scrollElement.clientHeight;
  const scrollWidth = isRoot ? Math.max(scrollElement.scrollWidth, document.body?.scrollWidth ?? 0) : scrollElement.scrollWidth;
  const scrollHeight = isRoot ? Math.max(scrollElement.scrollHeight, document.body?.scrollHeight ?? 0) : scrollElement.scrollHeight;
  const horizontalClientWidth = pairedHorizontal?.clientWidth;
  const horizontalScrollWidth = pairedHorizontal?.scrollWidth;
  const hasHorizontal = horizontalClientWidth !== undefined && horizontalScrollWidth !== undefined
    ? horizontalScrollWidth > horizontalClientWidth
    : scrollWidth > clientWidth;
  if (!hasHorizontal && scrollHeight <= clientHeight) return null;
  return {
    element: scrollElement,
    rect: isRoot ? new DOMRect(0, 0, window.innerWidth, window.innerHeight) : rect,
    left: scrollElement.scrollLeft,
    top: scrollElement.scrollTop,
    clientWidth,
    clientHeight,
    scrollWidth,
    scrollHeight,
    horizontalElement: pairedHorizontal,
    horizontalRect,
    horizontalLeft: pairedHorizontal?.scrollLeft,
    horizontalClientWidth,
    horizontalScrollWidth,
    active,
  };
}

function scrollableTarget(target: EventTarget | null): HTMLElement | null {
  let element = asElement(target);
  while (element && element !== document.documentElement) {
    const hasRange = element.scrollHeight > element.clientHeight || element.scrollWidth > element.clientWidth;
    const overflow = getComputedStyle(element).overflow + getComputedStyle(element).overflowX + getComputedStyle(element).overflowY;
    if (hasRange && /(auto|scroll|overlay)/.test(overflow)) return element;
    element = element.parentElement;
  }
  const root = document.scrollingElement as HTMLElement | null;
  return root && (root.scrollHeight > root.clientHeight || root.scrollWidth > root.clientWidth) ? root : null;
}

export function OverlayScrollbars() {
  const { t } = useI18n();
  const [surface, setSurface] = useState<Surface | null>(null);
  const overlayRef = useRef<HTMLDivElement>(null);
  const hideTimer = useRef<number | null>(null);
  const drag = useRef<DragState | null>(null);

  const update = useCallback((element: HTMLElement, active: boolean) => {
    // A non-scrolling target must not inherit a dismissed dialog's thumb.
    setSurface(captureSurface(element, active));
  }, []);

  const reveal = useCallback((element: HTMLElement) => {
    const target = element.classList.contains("timeline-scrollbar")
      ? element.closest<HTMLElement>(".timeline-viewport") ?? element
      : element;
    update(target, true);
    if (hideTimer.current !== null) window.clearTimeout(hideTimer.current);
    hideTimer.current = window.setTimeout(() => {
      setSurface((current) => current?.element === target ? { ...current, active: false } : current);
      hideTimer.current = null;
    }, HIDE_AFTER_MS);
  }, [update]);

  useEffect(() => {
    const element = surface?.element;
    if (!element || !surface.active || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      setSurface(current => current?.element === element ? captureSurface(element, current.active) : current);
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [surface?.element, surface?.active]);

  useEffect(() => {
    const onScroll = (event: Event) => {
      const target = asElement(event.target);
      if (target) reveal(target);
    };
    const onInput = (event: Event) => {
      if (event.target instanceof Element && event.target.closest(".overlay-scrollbars")) return;
      const target = scrollableTarget(event.target);
      if (target) reveal(target);
    };
    const onGeometry = () => {
      setSurface((current) => current ? captureSurface(current.element, current.active) : current);
    };
    document.addEventListener("scroll", onScroll, true);
    document.addEventListener("wheel", onInput, { capture: true, passive: true });
    document.addEventListener("pointerdown", onInput, true);
    document.addEventListener("keydown", onInput, true);
    window.addEventListener("resize", onGeometry);
    return () => {
      document.removeEventListener("scroll", onScroll, true);
      document.removeEventListener("wheel", onInput, true);
      document.removeEventListener("pointerdown", onInput, true);
      document.removeEventListener("keydown", onInput, true);
      window.removeEventListener("resize", onGeometry);
      if (hideTimer.current !== null) window.clearTimeout(hideTimer.current);
    };
  }, [reveal]);

  const moveTo = useCallback((axis: "x" | "y", value: number) => {
    if (!surface) return;
    if (axis === "x") (surface.horizontalElement ?? surface.element).scrollLeft = value;
    else surface.element.scrollTop = value;
    reveal(surface.element);
  }, [reveal, surface]);

  useEffect(() => {
    const root = overlayRef.current;
    if (!root || !surface) return;
    const onWheel = (event: WheelEvent) => {
      const target = event.target instanceof Element ? event.target : null;
      const track = target?.closest<HTMLElement>(".overlay-scrollbar-track");
      if (!track) return;
      const axis = track.classList.contains("vertical") ? "y" : "x";
      const delta = axis === "y" ? event.deltaY : event.deltaX || event.deltaY;
      if (delta === 0) return;
      event.preventDefault();
      moveTo(axis, (axis === "x" ? surface.horizontalLeft ?? surface.left : surface.top) + delta);
    };
    root.addEventListener("wheel", onWheel, { passive: false });
    return () => root.removeEventListener("wheel", onWheel);
  }, [moveTo, surface]);

  const finishDrag = useCallback(() => {
    if (!drag.current) return;
    drag.current = null;
    if (surface) reveal(surface.element);
  }, [reveal, surface]);

  const begin = (axis: "x" | "y", metrics: AxisMetrics, event: ReactPointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    event.stopPropagation();
    const coordinate = axis === "x" ? event.clientX : event.clientY;
    if (coordinate < metrics.thumbStart || coordinate > metrics.thumbStart + metrics.thumbLength) {
      const ratio = Math.max(0, Math.min(1, (coordinate - metrics.trackStart - metrics.thumbLength / 2) / Math.max(1, metrics.trackLength - metrics.thumbLength)));
      moveTo(axis, ratio * metrics.maxScroll);
      return;
    }
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { axis, pointer: event.pointerId, coordinate, scrollOffset: metrics.scrollOffset };
    if (hideTimer.current !== null) window.clearTimeout(hideTimer.current);
    hideTimer.current = null;
  };

  if (!surface) return null;
  const horizontal = scrollbarMetrics(surface, "x");
  const vertical = scrollbarMetrics(surface, "y");
  if (!horizontal && !vertical) return null;
  const opacity = surface.active ? 1 : 0;
  const common = {
    className: `overlay-scrollbar-track${surface.active ? " is-visible" : ""}`,
    style: { opacity, pointerEvents: surface.active ? "auto" as const : "none" as const },
    "aria-hidden": !surface.active,
  };
  return <div ref={overlayRef} className="overlay-scrollbars" aria-live="off">
    {vertical && <div {...common} className={`${common.className} vertical`} style={{ ...common.style, left: Math.max(0, surface.rect.right - TRACK_EDGE_PX), top: surface.rect.top, height: surface.clientHeight }}
      onPointerDown={(event) => begin("y", vertical, event)}>
      <div role="scrollbar" aria-label={t("a11y.verticalScroll")} aria-orientation="vertical" aria-valuemin={0} aria-valuemax={Math.round(vertical.maxScroll)} aria-valuenow={Math.round(vertical.scrollOffset)} tabIndex={surface.active ? 0 : -1}
        className="overlay-scrollbar-thumb" style={{ top: scrollbarThumbOffset(vertical), height: vertical.thumbLength }}
        onPointerDown={(event) => begin("y", vertical, event)}
        onPointerMove={(event) => { const state = drag.current; if (state?.axis === "y" && state.pointer === event.pointerId) moveTo("y", state.scrollOffset + (event.clientY - state.coordinate) * vertical.maxScroll / Math.max(1, vertical.trackLength - vertical.thumbLength)); }}
        onPointerUp={finishDrag} onPointerCancel={finishDrag} onLostPointerCapture={finishDrag}
        onKeyDown={(event) => { const step = event.key === "ArrowUp" ? -40 : event.key === "ArrowDown" ? 40 : event.key === "PageUp" ? -surface.clientHeight : event.key === "PageDown" ? surface.clientHeight : 0; if (step || event.key === "Home" || event.key === "End") { event.preventDefault(); event.stopPropagation(); moveTo("y", event.key === "Home" ? 0 : event.key === "End" ? vertical.maxScroll : vertical.scrollOffset + step); } }} />
    </div>}
    {horizontal && <div {...common} className={`${common.className} horizontal`} style={{ ...common.style, ...timelineHorizontalTrackGeometry(surface.rect, surface.horizontalRect ?? surface.rect), width: surface.horizontalClientWidth ?? surface.clientWidth }}
      onPointerDown={(event) => begin("x", horizontal, event)}>
      <div role="scrollbar" aria-label={t("a11y.horizontalScroll")} aria-orientation="horizontal" aria-valuemin={0} aria-valuemax={Math.round(horizontal.maxScroll)} aria-valuenow={Math.round(horizontal.scrollOffset)} tabIndex={surface.active ? 0 : -1}
        className="overlay-scrollbar-thumb" style={{ left: scrollbarThumbOffset(horizontal), width: horizontal.thumbLength }}
        onPointerDown={(event) => begin("x", horizontal, event)}
        onPointerMove={(event) => { const state = drag.current; if (state?.axis === "x" && state.pointer === event.pointerId) moveTo("x", state.scrollOffset + (event.clientX - state.coordinate) * horizontal.maxScroll / Math.max(1, horizontal.trackLength - horizontal.thumbLength)); }}
        onPointerUp={finishDrag} onPointerCancel={finishDrag} onLostPointerCapture={finishDrag}
        onKeyDown={(event) => { const step = event.key === "ArrowLeft" ? -40 : event.key === "ArrowRight" ? 40 : event.key === "PageUp" ? -surface.clientWidth : event.key === "PageDown" ? surface.clientWidth : 0; if (step || event.key === "Home" || event.key === "End") { event.preventDefault(); event.stopPropagation(); moveTo("x", event.key === "Home" ? 0 : event.key === "End" ? horizontal.maxScroll : horizontal.scrollOffset + step); } }} />
    </div>}
  </div>;
}
