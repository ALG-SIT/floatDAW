import { useEffect, useRef, useState } from "react";
import { dbToUnit, FADER_MAX_DB, FADER_MIN_DB, formatDb, NEG_INFINITY, snapDb, unitToDb } from "./dbMapping";
import { useI18n } from "../i18n";

interface Props {
  value: number;
  onChange: (value: number) => void;
  /** Commits an explicit value, so the parent never resolves it from a stale draft. */
  onCommit: (value: number) => void;
  onCancel?: () => void;
  readoutPosition?: "below" | "above";
}

const WHEEL_COMMIT_DELAY_MS = 120;
/** Labelled scale stops, top to bottom. Spacing follows dbToUnit so no two labels collide at the compact height. */
const FADER_TICKS = [FADER_MAX_DB, 0, -30, -60, FADER_MIN_DB] as const;

/**
 * Mixer channel fader.
 * - Pointer drag, wheel, keyboard, double-click reset, and typed entry all
 *   preview through onChange and commit an explicit value through onCommit.
 *   One finished gesture is one commit; gestures without movement commit nothing.
 * - Wheel ticks preview immediately but commit once, trailing after the last
 *   tick, so one scroll gesture stays one CommandBus transaction (one Undo
 *   step) instead of spraying one transaction per wheel notch.
 * - The wheel listener is native and non-passive: React attaches wheel
 *   listeners as passive at the root, so a React onWheel preventDefault is
 *   ignored and the page would scroll while adjusting the fader.
 * - A pending wheel timer is dropped (never flushed) as soon as another
 *   gesture starts or the pointer gesture is cancelled, so a trailing commit
 *   can never confirm an abandoned preview. Only an uninterrupted wheel
 *   gesture still pending at unmount is flushed.
 */
export default function Fader({ value, onChange, onCommit, onCancel, readoutPosition = "below" }: Props) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false);
  const travelRef = useRef<HTMLDivElement | null>(null);
  // Events fire faster than the parent re-renders, so gesture math must read
  // the latest rendered value and callbacks through refs, never closures.
  const valueRef = useRef(value);
  const latest = useRef({ onChange, onCommit, onCancel });
  useEffect(() => {
    valueRef.current = value;
    latest.current = { onChange, onCommit, onCancel };
  });
  // Last previewed value and whether the active gesture changed anything.
  const lastSentRef = useRef(value);
  const gestureDirtyRef = useRef(false);
  const keyDirtyRef = useRef(false);
  // Uncommitted wheel preview and its trailing commit timer.
  const wheelPendingRef = useRef<number | null>(null);
  const wheelTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  // Set while a typed entry is abandoned with Escape.
  const editEscapedRef = useRef(false);

  const send = (next: number) => {
    lastSentRef.current = next;
    onChange(next);
  };
  const sendLatest = (next: number) => {
    lastSentRef.current = next;
    latest.current.onChange(next);
  };

  const dropWheel = () => {
    if (wheelTimerRef.current !== null) {
      clearTimeout(wheelTimerRef.current);
      wheelTimerRef.current = null;
    }
    wheelPendingRef.current = null;
  };
  const flushWheel = () => {
    wheelTimerRef.current = null;
    const pending = wheelPendingRef.current;
    wheelPendingRef.current = null;
    if (pending !== null) latest.current.onCommit(pending);
  };

  useEffect(() => {
    const el = travelRef.current;
    if (!el) return;
    const onWheelNative = (event: WheelEvent) => {
      if (event.deltaY === 0) return;
      event.preventDefault();
      const delta = (event.deltaY < 0 ? 1 : -1) * (event.shiftKey ? 0.1 : 0.5);
      // Accumulate from the uncommitted wheel preview, not the last render:
      // ticks in the same frame would otherwise all send the same value.
      const base = wheelPendingRef.current ?? valueRef.current;
      const next = snapDb(Math.max(FADER_MIN_DB, Math.min(FADER_MAX_DB, base + delta)), 0.12);
      wheelPendingRef.current = next;
      sendLatest(next);
      if (wheelTimerRef.current !== null) clearTimeout(wheelTimerRef.current);
      wheelTimerRef.current = setTimeout(flushWheel, WHEEL_COMMIT_DELAY_MS);
    };
    el.addEventListener("wheel", onWheelNative, { passive: false });
    return () => {
      el.removeEventListener("wheel", onWheelNative);
      // Only an uninterrupted wheel gesture can still be pending here: every
      // other gesture path and every cancel drops the timer first.
      if (wheelTimerRef.current !== null) {
        clearTimeout(wheelTimerRef.current);
        wheelTimerRef.current = null;
        const pending = wheelPendingRef.current;
        wheelPendingRef.current = null;
        if (pending !== null) latest.current.onCommit(pending);
      }
    };
  }, []);

  // M04: Shift fine-drag scales the delta from the gesture start (like Knob
  // and the SVG drag gestures). A fine press anchors without jumping.
  const gesture = useRef<{ startRaw: number; startValue: number } | null>(null);
  const beginFineGesture = (element: HTMLElement, clientY: number) => {
    const rect = element.getBoundingClientRect();
    gesture.current = {
      startRaw: unitToDb(1 - (clientY - rect.top) / rect.height),
      // Absorb an uncommitted wheel preview so starting a drag right after a
      // wheel gesture does not discard it.
      startValue: wheelPendingRef.current ?? valueRef.current,
    };
    dropWheel();
  };
  const setFromPointer = (element: HTMLElement, clientY: number, fine: boolean) => {
    const rect = element.getBoundingClientRect();
    const raw = unitToDb(1 - (clientY - rect.top) / rect.height);
    if (fine) {
      if (!gesture.current) beginFineGesture(element, clientY);
      const g = gesture.current!;
      send(snapDb(g.startValue + (raw - g.startRaw) * .15, .15));
    } else {
      gesture.current = null;
      send(snapDb(raw, .7));
    }
    gestureDirtyRef.current = true;
  };

  const KEY_DELTAS: Record<string, number> = {
    ArrowUp: 0.5,
    ArrowRight: 0.5,
    ArrowDown: -0.5,
    ArrowLeft: -0.5,
    PageUp: 5,
    PageDown: -5,
  };
  const handleTravelKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape") {
      if (keyDirtyRef.current) {
        event.preventDefault();
        event.stopPropagation();
        keyDirtyRef.current = false;
        latest.current.onCancel?.();
      }
      return;
    }
    if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      event.stopPropagation();
      const next = event.key === "Home" ? FADER_MIN_DB : FADER_MAX_DB;
      dropWheel();
      send(next);
      keyDirtyRef.current = true;
      return;
    }
    const delta = KEY_DELTAS[event.key];
    if (delta === undefined) return;
    event.preventDefault();
    event.stopPropagation();
    const scaled = event.shiftKey ? delta * 0.2 : delta;
    // Auto-repeat arrives faster than re-renders: accumulate from the last
    // preview while a keyboard gesture is in flight.
    // A newer keyboard gesture supersedes a pending wheel preview; its keyup
    // commit covers the final value.
    dropWheel();
    const base = keyDirtyRef.current ? lastSentRef.current : valueRef.current;
    send(snapDb(Math.max(FADER_MIN_DB, Math.min(FADER_MAX_DB, base + scaled)), 0.12));
    keyDirtyRef.current = true;
  };
  const handleTravelKeyUp = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Escape" && (KEY_DELTAS[event.key] !== undefined || event.key === "Home" || event.key === "End")) {
      event.stopPropagation();
      if (keyDirtyRef.current) {
        keyDirtyRef.current = false;
        onCommit(lastSentRef.current);
      }
    }
  };

  const readout = editing ? <input className="fader-value-input" type="text" inputMode="decimal" aria-label={t("track.gain")} autoFocus defaultValue={value.toFixed(1)} onFocus={event => event.currentTarget.select()}
      onBlur={(e) => {
        const raw = e.target.value.trim();
        const escaped = editEscapedRef.current;
        editEscapedRef.current = false;
        // Escape or an empty/cleared field abandons the edit: never coerce "" to 0.
        if (!escaped && raw !== "" && Number.isFinite(Number(raw))) {
          const next = Math.max(FADER_MIN_DB, Math.min(FADER_MAX_DB, Number(raw)));
          dropWheel();
          send(next);
          onCommit(next);
        } else if (!escaped) {
          onCancel?.();
        }
        setEditing(false);
      }}
      onKeyDown={e => {
        if (e.key === "Enter") e.currentTarget.blur();
        else if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          // Abandon the edit without committing. Closing directly (rather than
          // via blur) keeps a single onBlur path; if unmounting the focused
          // input fires blur, the flag still guards it.
          editEscapedRef.current = true;
          onCancel?.();
          setEditing(false);
        }
      }} /> : <button type="button" className="fader-value" title={`${t("track.gain")}: ${formatDb(value)} dB`} onClick={() => { dropWheel(); editEscapedRef.current = false; setEditing(true); }}>{formatDb(value)} dB</button>;

  return <div className={`fader-control${readoutPosition === "above" ? " fader-readout-first" : ""}`}>
    {readoutPosition === "above" && <div className="fader-readout-above">{readout}</div>}
    <div className="fader-scale" aria-hidden="true">{/* Max (+6), unity (0), two reference depths and the bottom stop (-inf) so the whole travel is readable. */}
      {FADER_TICKS.map(db => <i key={db} className={db === 0 ? "fader-tick-unity" : db === FADER_MAX_DB || db === FADER_MIN_DB ? "fader-tick-end" : undefined} style={{ bottom: `${dbToUnit(db) * 100}%` }}>{db <= FADER_MIN_DB ? NEG_INFINITY : db > 0 ? `+${db}` : db}</i>)}
    </div>
    <div ref={travelRef} className="fader-travel" role="slider" tabIndex={0}
      aria-label={t("track.gain")} aria-valuemin={FADER_MIN_DB} aria-valuemax={FADER_MAX_DB}
      aria-valuenow={value} aria-valuetext={`${formatDb(value)} dB`}
      onDoubleClick={() => { gesture.current = null; gestureDirtyRef.current = false; dropWheel(); editEscapedRef.current = false; setEditing(true); }}
      onPointerDown={(event) => {
        // Option/Alt-click resets to unity; double-click types a value, like every knob.
        if (event.altKey) { gesture.current = null; gestureDirtyRef.current = false; dropWheel(); send(0); onCommit(0); return; }
        event.currentTarget.setPointerCapture(event.pointerId);
        gestureDirtyRef.current = false;
        if (event.shiftKey) beginFineGesture(event.currentTarget, event.clientY);
        else {
          dropWheel();
          setFromPointer(event.currentTarget, event.clientY, event.shiftKey);
        }
      }}
      onPointerMove={(event) => { if (event.currentTarget.hasPointerCapture(event.pointerId)) setFromPointer(event.currentTarget, event.clientY, event.shiftKey); }}
      onPointerUp={(event) => {
        event.currentTarget.releasePointerCapture(event.pointerId);
        gesture.current = null;
        if (gestureDirtyRef.current) {
          gestureDirtyRef.current = false;
          onCommit(lastSentRef.current);
        }
      }}
      onPointerCancel={() => { gesture.current = null; gestureDirtyRef.current = false; dropWheel(); onCancel?.(); }}
      onKeyDown={handleTravelKeyDown}
      onKeyUp={handleTravelKeyUp}
      onBlur={() => {
        if (keyDirtyRef.current) {
          keyDirtyRef.current = false;
          onCommit(lastSentRef.current);
        }
      }}>
      <span style={{ bottom: `calc(${dbToUnit(value) * 100}% - 7px)` }} />
    </div>
    {readoutPosition === "below" && readout}
  </div>;
}
