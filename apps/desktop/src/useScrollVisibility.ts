import { useEffect, type RefObject } from "react";

const HIDE_DELAY_MS = 800;
const hideTimers = new WeakMap<HTMLElement, number>();

/** Reveal a scroll surface briefly after a scroll, keyboard, wheel, or pointer action. */
export function revealTransientScrollbar(element: HTMLElement): void {
  element.classList.add("scroll-active");
  const previousTimer = hideTimers.get(element);
  if (previousTimer !== undefined) window.clearTimeout(previousTimer);
  hideTimers.set(element, window.setTimeout(() => {
    element.classList.remove("scroll-active");
    hideTimers.delete(element);
  }, HIDE_DELAY_MS));
}

/** Briefly reveals native scrollbars while a scroll surface is in use. */
export function useScrollVisibility<T extends HTMLElement>(ref: RefObject<T | null>): void {
  useEffect(() => {
    const element = ref.current;
    if (!element) return;
    const show = () => revealTransientScrollbar(element);
    element.addEventListener("scroll", show, { passive: true });
    element.addEventListener("wheel", show, { passive: true });
    element.addEventListener("keydown", show);
    element.addEventListener("pointerdown", show);
    element.addEventListener("focus", show);
    return () => {
      element.removeEventListener("scroll", show);
      element.removeEventListener("wheel", show);
      element.removeEventListener("keydown", show);
      element.removeEventListener("pointerdown", show);
      element.removeEventListener("focus", show);
      element.classList.remove("scroll-active");
      const timer = hideTimers.get(element);
      if (timer !== undefined) window.clearTimeout(timer);
      hideTimers.delete(element);
    };
  }, [ref]);
}
