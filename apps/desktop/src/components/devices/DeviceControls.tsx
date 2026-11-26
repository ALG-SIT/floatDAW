import { useCallback, useId, useRef } from "react";
import { NEG_INFINITY } from "../dbMapping";
import type { CSSProperties, KeyboardEvent, PointerEvent as ReactPointerEvent, ReactNode } from "react";
import Knob from "../Knob";
import type { DeviceController, ParamValues } from "./useDeviceController";
import { METER_FLOOR_DB } from "./useEditorMeters";
import { clamp, linPosition } from "./deviceMath";

// ---------------------------------------------------------------------------
// Parameter controls

export interface DeviceKnobProps {
  ctl: DeviceController;
  id: string;
  label: string;
  format: (value: number) => string;
  size?: "large" | "normal" | "small";
  logarithmic?: boolean;
  /** Value used when the instance does not report this parameter. */
  fallback?: number;
  step?: number;
  centerSnap?: boolean;
  /** Typed-entry unit boundary forwarded to Knob. */
  entry?: { toEntry: (value: number) => string; fromEntry: (raw: string) => number | null };
  /** Accent colour token for the knob indicator, e.g. a band colour. */
  tone?: string;
}

/** Rotary control bound to one parameter: drag previews, release commits once. */
export function DeviceKnob({ ctl, id, label, format, size = "normal", logarithmic, fallback = 0, step, centerSnap, entry, tone }: DeviceKnobProps) {
  const spec = ctl.spec(id);
  const min = spec?.minimum ?? 0;
  const max = spec?.maximum ?? 1;
  const value = ctl.value(id, fallback);
  return (
    <div className={`device-knob ${size}`} data-param={id} style={tone ? ({ "--device-tone": tone } as CSSProperties) : undefined}>
      <span className="device-knob-label">{label}</span>
      <Knob
        label={label}
        value={value}
        min={min}
        max={max}
        defaultValue={spec?.default_value ?? fallback}
        logarithmic={logarithmic}
        step={step ?? (logarithmic ? (max - min) / 1000 : (max - min) / 200)}
        centerSnap={centerSnap}
        disabled={!spec}
        format={format}
        entry={entry}
        onChange={(next) => ctl.preview({ [id]: next })}
        onCommit={(next) => void ctl.commit({ [id]: next })}
        onCancel={() => ctl.cancel([id])}
      />
    </div>
  );
}

export function DeviceSwitch({ ctl, id, label, fallback = 0 }: { ctl: DeviceController; id: string; label: string; fallback?: number }) {
  const on = ctl.value(id, fallback) >= 0.5;
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      className={`device-switch ${on ? "on" : ""}`}
      disabled={!ctl.spec(id)}
      data-param={id}
      onClick={() => void ctl.commit({ [id]: on ? 0 : 1 })}
    >
      <span className="device-switch-led" aria-hidden="true" />
      {label}
    </button>
  );
}

export function DeviceSegmented({
  ctl,
  id,
  label,
  options,
  fallback = 0,
  className = "",
}: {
  ctl: DeviceController;
  id: string;
  label: string;
  options: readonly { value: number; label: ReactNode; title?: string }[];
  fallback?: number;
  className?: string;
}) {
  const current = Math.round(ctl.value(id, fallback));
  const disabled = !ctl.spec(id);
  return (
    <div className={`device-segmented ${className}`} role="radiogroup" aria-label={label} data-param={id}>
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          role="radio"
          aria-checked={current === option.value}
          title={option.title}
          disabled={disabled}
          className={current === option.value ? "active" : ""}
          onClick={() => void ctl.commit({ [id]: option.value })}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Meters

const METER_TICKS = [0, -6, -12, -24, -36, -48];

/** Vertical peak meter with hold line and an optional draggable marker slot. */
export function LevelMeter({
  label,
  db,
  holdDb,
  floorDb = METER_FLOOR_DB,
  ceilingDb = 6,
  markerDb,
  children,
}: {
  label: string;
  db: number;
  holdDb?: number;
  floorDb?: number;
  ceilingDb?: number;
  markerDb?: number;
  children?: ReactNode;
}) {
  const pos = (value: number) => linPosition(value, floorDb, ceilingDb) * 100;
  return (
    <div className="device-meter" role="meter" aria-label={label} aria-valuemin={floorDb} aria-valuemax={ceilingDb} aria-valuenow={Math.round(db * 10) / 10}>
      <span className="device-meter-label">{label}</span>
      <div className="device-meter-track">
        <div className="device-meter-fill" style={{ clipPath: `inset(${(100 - pos(db)).toFixed(2)}% 0 0 0)` }} />
        {holdDb !== undefined && holdDb > floorDb && <div className="device-meter-hold" style={{ bottom: `${pos(holdDb)}%` }} />}
        {markerDb !== undefined && <div className="device-meter-marker" style={{ bottom: `${pos(markerDb)}%` }} />}
        {METER_TICKS.filter((tick) => tick <= ceilingDb && tick >= floorDb).map((tick) => (
          <i key={tick} className="device-meter-tick" style={{ bottom: `${pos(tick)}%` }} data-db={tick} />
        ))}
        {children}
      </div>
      <span className="device-meter-value">{db <= floorDb + 0.05 ? NEG_INFINITY : db.toFixed(1)}</span>
    </div>
  );
}

/** Top-down gain-reduction bar, as on a hardware compressor's GR column. */
export function ReductionMeter({ label, shortLabel, db, maxDb = 24 }: { label: string; shortLabel?: string; db: number; maxDb?: number }) {
  return (
    <div className="device-meter reduction" role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={maxDb} aria-valuenow={Math.round(db * 10) / 10}>
      <span className="device-meter-label" title={label}>{shortLabel ?? label}</span>
      <div className="device-meter-track">
        <div className="device-meter-fill" style={{ height: `${clamp(db / maxDb, 0, 1) * 100}%` }} />
        {[3, 6, 12, 18].filter((tick) => tick < maxDb).map((tick) => (
          <i key={tick} className="device-meter-tick" style={{ top: `${(tick / maxDb) * 100}%` }} data-db={-tick} />
        ))}
      </div>
      <span className="device-meter-value">{db < 0.05 ? "0.0" : `−${db.toFixed(1)}`}</span>
    </div>
  );
}

const NEEDLE_MARKS = [0, 1, 2, 3, 5, 7, 10, 15, 20];

/** Analogue-style gain-reduction needle: rests at 0 on the right and swings left. */
export function NeedleMeter({ label, db, maxDb = 20 }: { label: string; db: number; maxDb?: number }) {
  // Hardware GR meters compress the top of the scale; a square-root law reads the same way.
  const angleFor = (value: number) => 50 - Math.sqrt(clamp(value, 0, maxDb) / maxDb) * 100;
  const angle = angleFor(db);
  const cx = 100;
  const cy = 108;
  const r = 82;
  const point = (deg: number, radius: number) => {
    const rad = ((deg - 90) * Math.PI) / 180;
    return [cx + radius * Math.cos(rad), cy + radius * Math.sin(rad)] as const;
  };
  const [ax, ay] = point(-50, r);
  const [bx, by] = point(50, r);

  return (
    <div className="device-needle" role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={maxDb} aria-valuenow={Math.round(db * 10) / 10}>
      <svg viewBox="0 0 200 124" aria-hidden="true">
        <path d={`M${ax} ${ay} A${r} ${r} 0 0 1 ${bx} ${by}`} className="device-needle-arc" />
        <path d={`M${point(-50, r)[0]} ${point(-50, r)[1]} A${r} ${r} 0 0 1 ${point(angleFor(6), r)[0]} ${point(angleFor(6), r)[1]}`} className="device-needle-arc hot" />
        {NEEDLE_MARKS.map((mark) => {
          const [x1, y1] = point(angleFor(mark), r);
          const [x2, y2] = point(angleFor(mark), r - 8);
          const [tx, ty] = point(angleFor(mark), r + 10);
          return (
            <g key={mark}>
              <line x1={x1} y1={y1} x2={x2} y2={y2} className="device-needle-tick" />
              <text x={tx} y={ty} className="device-needle-text">{mark}</text>
            </g>
          );
        })}
        <line x1={cx} y1={cy} x2={cx} y2={cy - r + 6} className="device-needle-hand" style={{ transform: `rotate(${angle.toFixed(2)}deg)`, transformOrigin: `${cx}px ${cy}px` }} />
        <circle cx={cx} cy={cy} r={6} className="device-needle-hub" />
      </svg>
      <span className="device-needle-caption">
        {label} <b>{db < 0.05 ? "0.0" : `−${db.toFixed(1)}`} dB</b>
      </span>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Displays and gestures

export function DeviceScreen({ label, hint, idleText, live, children, className = "", footer }: {
  label: string;
  hint?: string;
  idleText?: string;
  live?: boolean;
  children: ReactNode;
  className?: string;
  footer?: ReactNode;
}) {
  const hintId = useId();
  return (
    <figure className={`device-screen ${className}`} aria-label={label} aria-describedby={hint ? hintId : undefined}>
      {children}
      {(hint || footer || (idleText && live === false)) && (
        <figcaption className="device-screen-caption">
          {hint && <span id={hintId}>{hint}</span>}
          {/* The idle note sits in the caption so it never covers handles or value tags in the plot. */}
          {idleText && live === false && <span className="device-screen-idle">{idleText}</span>}
          {footer}
        </figcaption>
      )}
    </figure>
  );
}

export interface DragPoint {
  x: number;
  y: number;
}

export interface DragHandlers<T> {
  /** Starts a gesture from a viewBox point; return null to ignore the press. */
  start: (point: DragPoint, target?: EventTarget | null) => T | null;
  /** `dx`/`dy` are viewBox units since the press, already scaled for Shift fine mode. */
  move: (context: T, delta: { dx: number; dy: number; point: DragPoint }) => ParamValues;
}

/**
 * Pointer gesture over an SVG display in viewBox units.
 * Move previews; release commits once; Escape or pointer cancel restores.
 */
export function useSvgDrag<T>(ctl: DeviceController, handlers: DragHandlers<T>) {
  const gesture = useRef<{ context: T; origin: DragPoint; pointer: DragPoint; virtual: DragPoint; last: ParamValues } | null>(null);
  const handlersRef = useRef(handlers);
  handlersRef.current = handlers;

  const toPoint = (event: { clientX: number; clientY: number; currentTarget: Element }): DragPoint => {
    const svg = event.currentTarget instanceof SVGSVGElement ? event.currentTarget : event.currentTarget.closest("svg");
    const rect = svg?.getBoundingClientRect();
    if (!svg || !rect || rect.width === 0 || rect.height === 0) return { x: 0, y: 0 };
    const [x = 0, y = 0, width = rect.width, height = rect.height] = (svg.getAttribute("viewBox") ?? "").split(/[\s,]+/).filter(Boolean).map(Number);
    const box = { x, y, width, height };
    return {
      x: box.x + ((event.clientX - rect.left) / rect.width) * box.width,
      y: box.y + ((event.clientY - rect.top) / rect.height) * box.height,
    };
  };

  const finish = useCallback(
    (commit: boolean) => {
      const active = gesture.current;
      gesture.current = null;
      if (!active) return;
      const ids = Object.keys(active.last);
      if (ids.length === 0) return;
      if (commit) void ctl.commit(active.last);
      else ctl.cancel(ids);
    },
    [ctl],
  );

  return {
    onPointerDown: (event: ReactPointerEvent<SVGSVGElement>) => {
      if (event.button !== 0) return;
      const point = toPoint(event);
      const context = handlersRef.current.start(point, event.target);
      if (context === null) return;
      event.preventDefault();
      event.currentTarget.setPointerCapture?.(event.pointerId);
      gesture.current = { context, origin: point, pointer: point, virtual: point, last: {} };
    },
    onPointerMove: (event: ReactPointerEvent<SVGSVGElement>) => {
      const active = gesture.current;
      if (!active) return;
      const point = toPoint(event);
      // Shift scales further motion by 1/10 from the current spot, without a jump.
      const scale = event.shiftKey ? 0.1 : 1;
      active.virtual = {
        x: active.virtual.x + (point.x - active.pointer.x) * scale,
        y: active.virtual.y + (point.y - active.pointer.y) * scale,
      };
      active.pointer = point;
      active.last = handlersRef.current.move(active.context, {
        dx: active.virtual.x - active.origin.x,
        dy: active.virtual.y - active.origin.y,
        point: active.virtual,
      });
      if (Object.keys(active.last).length > 0) ctl.preview(active.last);
    },
    onPointerUp: () => finish(true),
    onPointerCancel: () => finish(false),
    onLostPointerCapture: () => {
      if (gesture.current) finish(true);
    },
    onKeyDown: (event: KeyboardEvent<SVGSVGElement>) => {
      if (event.key === "Escape" && gesture.current) {
        event.preventDefault();
        finish(false);
      }
    },
  };
}

/**
 * Keyboard gesture for a focusable SVG handle. Arrow keys preview, key release
 * commits, Escape restores. `step` maps a direction to new parameter values.
 */
export function useKeyGesture(
  ctl: DeviceController,
  step: (direction: "up" | "down" | "left" | "right", fine: boolean, coarse: boolean) => ParamValues | null,
) {
  const pending = useRef<ParamValues | null>(null);
  const stepRef = useRef(step);
  stepRef.current = step;
  const commit = () => {
    if (pending.current) void ctl.commit(pending.current);
    pending.current = null;
  };
  const directions: Record<string, "up" | "down" | "left" | "right"> = { ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right" };
  return {
    onKeyDown: (event: KeyboardEvent<SVGElement>) => {
      if (event.key === "Escape" && pending.current) {
        event.preventDefault();
        event.stopPropagation();
        ctl.cancel(Object.keys(pending.current));
        pending.current = null;
        return;
      }
      const direction = directions[event.key];
      if (!direction) return;
      const values = stepRef.current(direction, event.shiftKey, event.altKey);
      event.preventDefault();
      event.stopPropagation();
      if (!values) return;
      pending.current = { ...(pending.current ?? {}), ...values };
      ctl.preview(values);
    },
    onKeyUp: (event: KeyboardEvent<SVGElement>) => {
      if (directions[event.key]) commit();
    },
    onBlur: commit,
  };
}
