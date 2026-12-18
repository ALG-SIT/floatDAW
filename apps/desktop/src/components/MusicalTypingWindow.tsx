import { useEffect, useMemo, useReducer, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useI18n } from "../i18n";
import { installMusicalTyping, MusicalTyping, TYPING_KEYS } from "../musicalTyping";
import "./MusicalTypingWindow.css";

// The keyboard lives in its own OS window, owned by the DAW window like a
// plug-in editor and closed with the OS title-bar control. The main window
// keeps the single note owner and every MIDI command; the keyboard window
// draws `MusicalTypingViewState` and relays its input back.
export const MUSICAL_TYPING_CLOSED_EVENT = "float://musical-typing/closed";
export const MUSICAL_TYPING_INPUT_EVENT = "float://musical-typing/input";
export const MUSICAL_TYPING_STATE_EVENT = "float://musical-typing/state";

export interface MusicalTypingViewState {
  target: string;
  playable: boolean;
  recording: boolean;
  canArm: boolean;
  error: boolean;
  octave: number;
  velocity: number;
  sustain: boolean;
  activeNotes: number[];
}

export type MusicalTypingInput =
  | { kind: "ready" }
  | { kind: "blur" }
  | { kind: "key"; down: boolean; key: string; code: string; repeat: boolean; meta: boolean; ctrl: boolean; alt: boolean; shift: boolean }
  | { kind: "press"; key: string }
  | { kind: "release"; key: string }
  | { kind: "octave"; delta: number }
  | { kind: "velocity"; delta: number }
  | { kind: "sustain" }
  | { kind: "arm" };

export interface MusicalTypingWindowProps {
  trackId: string | null;
  trackName: string;
  instanceId: string | null;
  instrumentName: string;
  recordingSession: string | null;
  onArm?: () => void;
  onClose: () => void;
}

// Show and hide are serialized so a fast toggle cannot reorder them.
let windowQueue: Promise<unknown> = Promise.resolve();
const queueWindow = (command: string, args?: Record<string, unknown>) => {
  const next = windowQueue.then(() => invoke(command, args));
  windowQueue = next.catch(() => undefined);
  return next;
};

/** Main window: owns the notes, captures typing in the DAW window and drives the keyboard window. */
export function MusicalTypingHost(props: MusicalTypingWindowProps) {
  const { t } = useI18n();
  const [, redraw] = useReducer(n => n + 1, 0);
  const [ready, markReady] = useReducer(n => n + 1, 0);
  const [error, setError] = useState(false);
  const owner = useMemo(() => new MusicalTyping((note, velocity) => {
    if (!props.instanceId) return;
    // Injection already monitors through the armed instrument; never audition twice.
    const result = props.recordingSession
      ? invoke("inject_midi", { events: [{ at_ms: null, sample_offset: null, status: velocity ? 0x90 : 0x80, data1: note, data2: velocity }] })
      : invoke("trigger_instrument_note", { instanceId: props.instanceId, note, velocity });
    void result.catch(() => setError(true));
  }, redraw), [props.trackId, props.instanceId, props.recordingSession]);
  useEffect(() => { setError(false); return props.instanceId ? installMusicalTyping(owner, window) : () => owner.releaseAll(); }, [owner, props.instanceId]);

  const latest = useRef({ props, owner });
  latest.current = { props, owner };
  const title = t("musicalTyping.title");
  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    const keep = (unlisten: () => void) => { if (disposed) unlisten(); else unlisteners.push(unlisten); };
    void listen(MUSICAL_TYPING_CLOSED_EVENT, () => latest.current.props.onClose()).then(keep);
    void listen<MusicalTypingInput>(MUSICAL_TYPING_INPUT_EVENT, ({ payload }) => {
      const { props: current, owner: notes } = latest.current;
      switch (payload.kind) {
        case "ready": markReady(); break;
        case "blur": notes.releaseAll(); break;
        // Replayed in the DAW window, so typing and every DAW shortcut behave
        // exactly as if the DAW window had the keyboard.
        case "key": document.body.dispatchEvent(new KeyboardEvent(payload.down ? "keydown" : "keyup", {
          key: payload.key, code: payload.code, repeat: payload.repeat, metaKey: payload.meta,
          ctrlKey: payload.ctrl, altKey: payload.alt, shiftKey: payload.shift, bubbles: true, cancelable: true,
        })); break;
        case "press": if (current.instanceId) notes.press(payload.key); break;
        case "release": notes.release(payload.key); break;
        case "octave": notes.setOctave(notes.octave + Math.sign(payload.delta)); break;
        case "velocity": notes.setVelocity(notes.velocity + Math.sign(payload.delta) * 8); break;
        case "sustain": notes.setSustain(!notes.sustain); break;
        case "arm": current.onArm?.(); break;
      }
    }).then(keep);
    void queueWindow("open_musical_typing", { title }).catch(() => latest.current.props.onClose());
    return () => {
      disposed = true;
      unlisteners.splice(0).forEach(unlisten => unlisten());
      void queueWindow("close_musical_typing").catch(() => undefined);
    };
  }, []);

  const state: MusicalTypingViewState = {
    target: `${props.trackName} · ${props.instrumentName}`,
    playable: Boolean(props.instanceId),
    recording: Boolean(props.recordingSession),
    canArm: Boolean(props.instanceId && props.onArm),
    error,
    octave: owner.octave,
    velocity: owner.velocity,
    sustain: owner.sustain,
    activeNotes: [...owner.activeNotes],
  };
  const serialized = JSON.stringify(state);
  useEffect(() => { publishState(JSON.parse(serialized)); }, [serialized, ready]);
  return null;
}

/**
 * Async Tauri commands run as separate tasks, so two calls sent back to back can arrive
 * out of order (a release before its press would leave the note held). Each channel
 * sends its next call only after the previous one settles; a failure does not stall it.
 */
export function sequential<T>(send: (value: T) => Promise<unknown>): (value: T) => Promise<void> {
  let tail: Promise<void> = Promise.resolve();
  return value => {
    tail = tail.then(() => send(value)).then(() => undefined, () => undefined);
    return tail;
  };
}

const relay = sequential((input: MusicalTypingInput) => invoke("musical_typing_input", { input }));
const publishState = sequential((state: unknown) => invoke("musical_typing_state", { state }));

/** The keyboard window: draws the state and relays every input to the main window. */
export function MusicalTypingPage() {
  const [state, setState] = useState<MusicalTypingViewState | null>(null);
  useEffect(() => {
    document.documentElement.classList.add("musical-typing-page");
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<MusicalTypingViewState>(MUSICAL_TYPING_STATE_EVENT, ({ payload }) => setState(payload)).then(stop => {
      if (disposed) stop(); else { unlisten = stop; relay({ kind: "ready" }); }
    });
    const key = (event: KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229) return;
      // Without ⌘/Ctrl the key belongs to the keyboard (Tab, Space, letters).
      if (!event.metaKey && !event.ctrlKey) event.preventDefault();
      relay({ kind: "key", down: event.type === "keydown", key: event.key, code: event.code, repeat: event.repeat, meta: event.metaKey, ctrl: event.ctrlKey, alt: event.altKey, shift: event.shiftKey });
    };
    const blur = () => relay({ kind: "blur" });
    window.addEventListener("keydown", key, true); window.addEventListener("keyup", key, true); window.addEventListener("blur", blur);
    return () => {
      disposed = true; unlisten?.();
      window.removeEventListener("keydown", key, true); window.removeEventListener("keyup", key, true); window.removeEventListener("blur", blur);
    };
  }, []);
  return state ? <MusicalTypingPanel state={state} send={relay} /> : null;
}

export function MusicalTypingPanel({ state, send }: { state: MusicalTypingViewState; send: (input: MusicalTypingInput) => void }) {
  const { t, th, isAdvanced } = useI18n();
  const active = new Set(state.activeNotes);
  return <section className="musical-typing" aria-label={t("musicalTyping.title")}>
    <div className="musical-typing-target"><span>{state.target}</span><kbd>⌘/Ctrl ⇧ K</kbd></div>
    {!state.playable && <p role="status">{t("musicalTyping.noInstrument")}</p>}
    {state.error && <p role="alert">{t("musicalTyping.error")}</p>}
    <div className="musical-typing-controls">
      <span>{t("musicalTyping.octave")} <button tabIndex={-1} onClick={() => send({ kind: "octave", delta: -1 })}>Z −</button> <b>{state.octave}</b> <button tabIndex={-1} onClick={() => send({ kind: "octave", delta: 1 })}>X +</button></span>
      <span>{t("musicalTyping.velocity")} <button tabIndex={-1} onClick={() => send({ kind: "velocity", delta: -1 })}>C −</button> <b>{state.velocity}</b> <button tabIndex={-1} onClick={() => send({ kind: "velocity", delta: 1 })}>V +</button></span>
      <button tabIndex={-1} aria-pressed={state.sustain} onClick={() => send({ kind: "sustain" })}>{t("musicalTyping.sustain")} ⇥</button>
    </div>
    <div className="musical-typing-keys">{TYPING_KEYS.map(([key, offset]) => {
      const black = [1, 3, 6, 8, 10].includes(offset % 12);
      const note = (state.octave + 1) * 12 + offset;
      return <button key={key} tabIndex={-1} disabled={!state.playable} className={`${black ? "black" : "white"}${active.has(note) ? " pressed" : ""}`}
        aria-label={`${key.toUpperCase()} · MIDI ${note}`}
        onPointerDown={event => { event.preventDefault(); event.currentTarget.setPointerCapture?.(event.pointerId); send({ kind: "press", key }); }}
        onPointerUp={() => send({ kind: "release", key })} onPointerCancel={() => send({ kind: "release", key })} onLostPointerCapture={() => send({ kind: "release", key })}
      ><span>{offset % 12 === 0 ? `C${state.octave + Math.floor(offset / 12)}` : ""}</span><kbd>{key.toUpperCase()}</kbd></button>;
    })}</div>
    {!isAdvanced && <p>{th("musicalTyping.help")}</p>}
    <footer>{state.recording ? t("musicalTyping.recording") : <>{!isAdvanced && <span>{th("musicalTyping.recordHint")}</span>}<button tabIndex={-1} disabled={!state.canArm} onClick={() => send({ kind: "arm" })}>{t("musicalTyping.arm")}</button></>}</footer>
  </section>;
}
