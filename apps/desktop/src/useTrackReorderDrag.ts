import { useCallback, useEffect, useRef } from "react";
import type { PointerEvent as ReactPointerEvent } from "react";
import { isTrackControl } from "./trackSelection";

/** Pointer travel (CSS px) before a press on the header becomes a reorder drag. */
export const REORDER_DRAG_THRESHOLD_PX = 4;
const EDGE_SCROLL_ZONE_PX = 28;
const EDGE_SCROLL_STEP_PX = 14;

/**
 * Track reorder by pointer events on the track header.
 *
 * HTML5 drag-and-drop is not usable here: Tauri's window drag-drop handler takes over native drag
 * sessions in WKWebView (macOS) and WebView2 (Windows), so `dragover`/`drop` inside the page are not
 * reliable. Pointer events behave the same on both. The drag only reorders:
 * - a press that never moves past the threshold is a plain click and sends nothing;
 * - Escape, pointercancel, window blur or an unmount cancel with nothing sent;
 * - release over another header sends exactly one reorder; a busy project sends none;
 * - a completed drag suppresses the following selection click.
 * The nearest scrollable ancestor of the header list auto-scrolls near its edges.
 */
export function useTrackReorderDrag(opts: {
  trackId: string;
  busy: boolean;
  onReorder: (sourceTrackId: string, toIndex: number) => void;
}) {
  const latest = useRef(opts);
  latest.current = opts;
  const cleanup = useRef<(() => void) | null>(null);
  const suppressClick = useRef(false);
  useEffect(() => () => cleanup.current?.(), []);

  const onPointerDown = useCallback((event: ReactPointerEvent<HTMLElement>) => {
    if (event.button !== 0 || latest.current.busy || cleanup.current || isTrackControl(event.target)
      || (event.target instanceof Element && event.target.closest("button"))) return;
    suppressClick.current = false;
    const handle = event.currentTarget;
    const found = handle.closest<HTMLElement>(".track-header");
    if (!found) return;
    const source: HTMLElement = found;
    const pointerId = event.pointerId;
    const startY = event.clientY;
    let dragging = false;
    let lastX = event.clientX;
    let lastY = startY;
    let raf = 0;
    const headers = () => Array.from(document.querySelectorAll<HTMLElement>(".track-header[data-track-index]"));
    const scroller = (() => {
      for (let el = source.parentElement; el; el = el.parentElement) {
        const overflowY = getComputedStyle(el).overflowY;
        if ((overflowY === "auto" || overflowY === "scroll") && el.scrollHeight > el.clientHeight) return el;
      }
      return null;
    })();
    // The drop is valid only on a header that is VISIBLE at the pointer: inside the source list, inside the
    // clip of every scrolling/overflow-hidden ancestor and the viewport (a header scrolled out of its
    // scroller is not under the pointer even though its rectangle still exists), and actually the topmost
    // element there (no overlay). Anything else - timeline, canvas, below the scroller - drops nothing.
    const visibleClip = () => {
      const list = source.parentElement;
      if (!list) return null;
      const lr = list.getBoundingClientRect();
      let { left, top, right, bottom } = lr;
      right = Math.min(right, window.innerWidth);
      bottom = Math.min(bottom, window.innerHeight);
      left = Math.max(left, 0);
      top = Math.max(top, 0);
      for (let el: HTMLElement | null = list.parentElement; el && el !== document.documentElement; el = el.parentElement) {
        const cs = getComputedStyle(el);
        if (cs.overflowX === "visible" && cs.overflowY === "visible") continue;
        const r = el.getBoundingClientRect();
        left = Math.max(left, r.left); top = Math.max(top, r.top);
        right = Math.min(right, r.right); bottom = Math.min(bottom, r.bottom);
      }
      return { left, top, right, bottom };
    };
    const targetIndex = (x: number, y: number): number | null => {
      const clip = visibleClip();
      if (!clip || x < clip.left || x >= clip.right || y < clip.top || y >= clip.bottom) return null;
      for (const h of headers()) {
        if (h.parentElement !== source.parentElement) continue;
        const r = h.getBoundingClientRect();
        if (x < Math.max(r.left, clip.left) || x >= Math.min(r.right, clip.right) || y < Math.max(r.top, clip.top) || y >= Math.min(r.bottom, clip.bottom)) continue;
        const top = typeof document.elementFromPoint === "function" ? document.elementFromPoint(x, y) : null;
        if (top && top.closest(".track-header") !== h) return null;
        return Number(h.dataset.trackIndex);
      }
      return null;
    };
    const mark = (x: number, y: number) => {
      const index = targetIndex(x, y);
      for (const h of headers()) h.classList.toggle("reorder-target", index !== null && Number(h.dataset.trackIndex) === index && h !== source);
    };
    const finish = () => {
      cancelAnimationFrame(raf);
      window.removeEventListener("pointermove", onMove, true);
      window.removeEventListener("pointerup", onUp, true);
      window.removeEventListener("pointercancel", onCancel, true);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("blur", onCancel);
      try { handle.releasePointerCapture(pointerId); } catch { /* already released */ }
      source.classList.remove("reordering");
      for (const h of headers()) h.classList.remove("reorder-target");
      document.body.classList.remove("track-reorder-active");
      cleanup.current = null;
    };
    const autoScroll = () => {
      if (!dragging || !scroller) return;
      const r = scroller.getBoundingClientRect();
      // Auto-scroll only while hovering the list's own edge; drop validity is decided separately.
      if (lastX >= r.left && lastX < r.right) {
        if (lastY >= r.top && lastY < r.top + EDGE_SCROLL_ZONE_PX) scroller.scrollTop -= EDGE_SCROLL_STEP_PX;
        else if (lastY < r.bottom && lastY > r.bottom - EDGE_SCROLL_ZONE_PX) scroller.scrollTop += EDGE_SCROLL_STEP_PX;
      }
      mark(lastX, lastY);
      raf = requestAnimationFrame(autoScroll);
    };
    function onMove(e: PointerEvent) {
      if (e.pointerId !== pointerId) return;
      lastX = e.clientX;
      lastY = e.clientY;
      if (!dragging) {
        if (Math.abs(e.clientY - startY) < REORDER_DRAG_THRESHOLD_PX) return;
        dragging = true;
        try { handle.setPointerCapture(pointerId); } catch { /* synthetic pointers cannot be captured */ }
        source.classList.add("reordering");
        document.body.classList.add("track-reorder-active");
        raf = requestAnimationFrame(autoScroll);
      }
      e.preventDefault();
      mark(e.clientX, e.clientY);
    }
    function onUp(e: PointerEvent) {
      if (e.pointerId !== pointerId) return;
      const wasDragging = dragging;
      const index = wasDragging ? targetIndex(e.clientX, e.clientY) : null;
      if (wasDragging) suppressClick.current = true;
      finish();
      const { busy, trackId, onReorder } = latest.current;
      if (!wasDragging || busy || index === null) return;
      if (index === Number(source.dataset.trackIndex)) return;
      onReorder(trackId, index);
    }
    function onCancel() { finish(); }
    function onKey(e: KeyboardEvent) {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      finish();
    }
    window.addEventListener("pointermove", onMove, true);
    window.addEventListener("pointerup", onUp, true);
    window.addEventListener("pointercancel", onCancel, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("blur", onCancel);
    cleanup.current = finish;
  }, []);

  const onClickCapture = useCallback((event: React.MouseEvent<HTMLElement>) => {
    if (!suppressClick.current) return;
    suppressClick.current = false;
    event.preventDefault();
    event.stopPropagation();
  }, []);

  return { onPointerDown, onClickCapture };
}
