import { useRef } from "react";

interface Props { value: number; min: number; max: number; defaultValue: number; label: string; size?: "small" | "normal"; centerSnap?: boolean; format?: (value: number) => string; onChange: (value: number) => void; onCommit: () => void; onCancel?: () => void; }

export default function Knob({ value, min, max, defaultValue, label, size = "normal", centerSnap, format = String, onChange, onCommit, onCancel }: Props) {
  const drag = useRef<{ y: number; value: number } | null>(null);
  const clamp = (next: number) => Math.max(min, Math.min(max, next));
  const update = (next: number) => {
    const centered = centerSnap && Math.abs(next) < (max - min) * 0.025 ? 0 : next;
    onChange(clamp(centered));
  };
  const angle = -135 + ((value - min) / (max - min)) * 270;
  return <div className={`knob-control ${size}`} title={`${label}: ${format(value)}`}>
    <button type="button" className="knob" aria-label={label} aria-valuemin={min} aria-valuemax={max} aria-valuenow={value} aria-valuetext={`${label}, ${format(value)}`} role="slider"
      onDoubleClick={() => { onChange(defaultValue); queueMicrotask(onCommit); }}
      onWheel={(event) => { event.preventDefault(); update(value + (event.deltaY < 0 ? 1 : -1) * (max - min) * (event.shiftKey ? .005 : .02)); queueMicrotask(onCommit); }}
      onPointerDown={(event) => { drag.current = { y: event.clientY, value }; event.currentTarget.setPointerCapture(event.pointerId); }}
      onPointerMove={(event) => { if (!drag.current) return; const scale = event.shiftKey ? .002 : .008; update(drag.current.value + (drag.current.y - event.clientY) * (max - min) * scale); }}
      onPointerUp={() => { if (drag.current) onCommit(); drag.current = null; }}
      onPointerCancel={() => { if (drag.current) onCancel?.(); drag.current = null; }}
      onKeyDown={(event) => {
        if (event.key === "Escape" && drag.current) { event.preventDefault(); onCancel?.(); drag.current = null; return; }
        const fine = (max - min) * .01;
        const coarse = (max - min) * .1;
        let next: number | null = null;
        if (event.key === "ArrowUp" || event.key === "ArrowRight") next = value + (event.shiftKey ? coarse : fine);
        if (event.key === "ArrowDown" || event.key === "ArrowLeft") next = value - (event.shiftKey ? coarse : fine);
        if (event.key === "PageUp") next = value + coarse;
        if (event.key === "PageDown") next = value - coarse;
        if (event.key === "Home") next = min;
        if (event.key === "End") next = max;
        if (next !== null) {
          event.preventDefault();
          update(next);
          queueMicrotask(onCommit);
        }
      }}>
      <i style={{ transform: `rotate(${angle}deg)` }} />
    </button><span>{format(value)}</span>
  </div>;
}

export function formatPan(value: number): string {
  if (Math.abs(value) < .005) return "C";
  return `${value < 0 ? "L" : "R"}${Math.round(Math.abs(value) * 100)}`;
}
