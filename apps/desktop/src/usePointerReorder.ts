import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type RefObject } from "react";

type Session<T> = {
  pointerId: number;
  sourceIndex: number;
  targetIndex: number | null;
  startX: number;
  startY: number;
  currentX: number;
  currentY: number;
  started: boolean;
  scopeKey: string;
  items: T[];
  ids: string[];
  handle: HTMLElement;
};

export interface PointerReorderOptions<T> {
  items: T[];
  scopeKey: string;
  disabled: boolean;
  getId: (item: T) => string;
  onReorder: (items: T[], moved: T) => void;
}

/** Pointer-based reordering that stays within one rendered chain. */
export function usePointerReorder<T>({ items, scopeKey, disabled, getId, onReorder }: PointerReorderOptions<T>) {
  const containerRef: RefObject<HTMLDivElement | null> = useRef<HTMLDivElement>(null);
  const sessionRef = useRef<Session<T> | null>(null);
  const [draggingIndex, setDraggingIndex] = useState<number | null>(null);
  const [overIndex, setOverIndex] = useState<number | null>(null);
  const draggedAtRef = useRef(0);
  const autoScrollFrameRef = useRef<number | null>(null);

  const clear = (release = true) => {
    const session = sessionRef.current;
    sessionRef.current = null;
    if (autoScrollFrameRef.current !== null) {
      cancelAnimationFrame(autoScrollFrameRef.current);
      autoScrollFrameRef.current = null;
    }
    if (release && session) {
      try {
        if (session.handle.hasPointerCapture(session.pointerId)) session.handle.releasePointerCapture(session.pointerId);
      } catch { /* Pointer capture may already have been released by the browser. */ }
    }
    setDraggingIndex(null);
    setOverIndex(null);
  };

  const valid = (session: Session<T>) => !disabled
    && session.scopeKey === scopeKey
    && session.items.length === items.length
    && session.items.every((item, index) => item === items[index] && session.ids[index] === getId(items[index]!));

  const indexAt = (x: number, y: number): number | null => {
    const container = containerRef.current;
    const element = typeof document.elementFromPoint === "function" ? document.elementFromPoint(x, y) : null;
    if (!container || !element || !container.contains(element)) return null;
    const row = element.closest<HTMLElement>("[data-pointer-reorder-index]");
    if (!row || !container.contains(row)) return null;
    const index = Number(row.dataset.pointerReorderIndex);
    return Number.isInteger(index) && index >= 0 && index < items.length ? index : null;
  };

  const startAutoScroll = () => {
    if (autoScrollFrameRef.current !== null) return;
    const tick = () => {
      const session = sessionRef.current;
      const container = containerRef.current;
      if (!session || !session.started || !container || !valid(session)) {
        autoScrollFrameRef.current = null;
        return;
      }
      let scrollable: HTMLElement | null = container;
      while (scrollable) {
        const style = window.getComputedStyle(scrollable);
        if (/(auto|scroll)/.test(style.overflowY) && scrollable.scrollHeight > scrollable.clientHeight) break;
        scrollable = scrollable.parentElement;
      }
      if (scrollable) {
        const rect = scrollable.getBoundingClientRect();
        const edge = Math.min(32, Math.max(16, rect.height * 0.12));
        let delta = 0;
        const insideHorizontalBounds = session.currentX >= rect.left && session.currentX <= rect.right;
        if (insideHorizontalBounds && session.currentY < rect.top + edge && scrollable.scrollTop > 0) delta = -12;
        else if (insideHorizontalBounds && session.currentY > rect.bottom - edge && scrollable.scrollTop + scrollable.clientHeight < scrollable.scrollHeight) delta = 12;
        if (delta !== 0) {
          scrollable.scrollTop += delta;
          session.targetIndex = indexAt(session.currentX, session.currentY);
          setOverIndex(session.targetIndex);
        }
      }
      autoScrollFrameRef.current = requestAnimationFrame(tick);
    };
    autoScrollFrameRef.current = requestAnimationFrame(tick);
  };

  useEffect(() => {
    const session = sessionRef.current;
    if (session && !valid(session)) clear();
  });

  useEffect(() => {
    const onWindowBlur = () => clear();
    window.addEventListener("blur", onWindowBlur);
    return () => {
      window.removeEventListener("blur", onWindowBlur);
      clear();
    };
  }, []);

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const session = sessionRef.current;
    if (!session || event.pointerId !== session.pointerId) return;
    if (!valid(session)) { clear(); return; }
    session.currentX = event.clientX;
    session.currentY = event.clientY;
    if (!session.started && Math.hypot(event.clientX - session.startX, event.clientY - session.startY) >= 4) {
      session.started = true;
      setDraggingIndex(session.sourceIndex);
      draggedAtRef.current = Date.now();
    }
    if (session.started) {
      event.preventDefault();
      draggedAtRef.current = Date.now();
      session.targetIndex = indexAt(event.clientX, event.clientY);
      setOverIndex(session.targetIndex);
      startAutoScroll();
    }
  };

  const onPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    const session = sessionRef.current;
    if (!session || event.pointerId !== session.pointerId) return;
    if (!valid(session)) { clear(); return; }
    if (session.started) {
      session.targetIndex = indexAt(event.clientX, event.clientY);
      const target = session.targetIndex;
      const source = session.sourceIndex;
      draggedAtRef.current = Date.now();
      clear();
      if (target !== null && source !== target) {
        const next = [...items];
        const [moved] = next.splice(source, 1);
        if (moved !== undefined) {
          next.splice(target, 0, moved);
          onReorder(next, moved);
        }
      }
      return;
    }
    clear();
  };

  const handleProps = (index: number) => ({
    style: { touchAction: "none" as const },
    onPointerDown: (event: ReactPointerEvent<HTMLElement>) => {
      if (disabled || !event.isPrimary || event.button !== 0 || index < 0 || index >= items.length) return;
      // A new deliberate click must not inherit the previous drag's click guard.
      draggedAtRef.current = 0;
      const handle = event.currentTarget;
      sessionRef.current = {
        pointerId: event.pointerId,
        sourceIndex: index,
        targetIndex: index,
        startX: event.clientX,
        startY: event.clientY,
        currentX: event.clientX,
        currentY: event.clientY,
        started: false,
        scopeKey,
        items: [...items],
        ids: items.map(getId),
        handle,
      };
      try { handle.setPointerCapture(event.pointerId); } catch { /* Some test/browser surfaces omit pointer capture. */ }
    },
    onLostPointerCapture: (event: ReactPointerEvent<HTMLElement>) => {
      if (sessionRef.current?.pointerId === event.pointerId) clear(false);
    },
    onClickCapture: (event: React.MouseEvent<HTMLElement>) => {
      if (event.detail > 0 && Date.now() - draggedAtRef.current < 500) {
        event.preventDefault();
        event.stopPropagation();
      }
    },
  });

  return {
    containerRef,
    draggingIndex,
    overIndex,
    containerProps: { onPointerMove, onPointerUp, onPointerCancel: () => clear() },
    handleProps,
  };
}
