import { useEffect, useRef, type KeyboardEventHandler } from "react";

interface Props {
  orientation: "vertical" | "horizontal";
  label: string;
  value: number;
  min: number;
  max: number;
  reverse?: boolean;
  hidden?: boolean;
  className?: string;
  title?: string;
  onResize: (value: number) => void;
  onKeyDown: KeyboardEventHandler<HTMLDivElement>;
  onDoubleClick?: () => void;
}

/** Shared dock divider. Drag deltas preserve the initial grab offset. */
export function PanelSplitter({ orientation, label, value, min, max, reverse, hidden, className, title, onResize, onKeyDown, onDoubleClick }: Props) {
  const drag = useRef<{ coordinate: number; value: number; pointer: number } | null>(null);
  const reset = () => { drag.current = null; };
  useEffect(() => {
    window.addEventListener("blur", reset);
    return () => window.removeEventListener("blur", reset);
  }, []);
  return <div role="separator" aria-label={label} aria-orientation={orientation}
    aria-valuemin={min} aria-valuemax={max} aria-valuenow={value} tabIndex={0}
    hidden={hidden} className={`panel-splitter ${className ?? ""}`} title={title}
    onKeyDown={onKeyDown} onDoubleClick={onDoubleClick}
    onPointerDown={event => {
      if (event.button !== 0) return;
      event.preventDefault();
      event.currentTarget.setPointerCapture(event.pointerId);
      drag.current = { coordinate: orientation === "vertical" ? event.clientX : event.clientY, value, pointer: event.pointerId };
    }}
    onPointerMove={event => {
      const start = drag.current;
      if (!start || event.pointerId !== start.pointer) return;
      const coordinate = orientation === "vertical" ? event.clientX : event.clientY;
      if (coordinate === start.coordinate) return;
      const direction = orientation === "horizontal" || reverse ? -1 : 1;
      onResize(Math.max(min, Math.min(max, start.value + direction * (coordinate - start.coordinate))));
    }}
    onPointerUp={event => {
      reset();
      if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
    }} onPointerCancel={reset} onLostPointerCapture={reset} />;
}
