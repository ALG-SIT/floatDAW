import { useEffect, useMemo, useReducer, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { installMusicalTyping, MusicalTyping, TYPING_KEYS } from "../musicalTyping";
import "./MusicalTypingWindow.css";

export interface MusicalTypingWindowProps {
  trackId: string | null;
  trackName: string;
  instanceId: string | null;
  instrumentName: string;
  recordingSession: string | null;
  onArm?: () => void;
  onClose: () => void;
}
export function MusicalTypingWindow(props: MusicalTypingWindowProps) {
  const { t } = useI18n();
  const [, redraw] = useReducer(n => n + 1, 0);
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
  const [position, setPosition] = useState<{ x: number; y: number } | null>(null);
  return <section className="musical-typing" role="dialog" aria-modal="false" aria-label={t("musicalTyping.title")} style={position ? { left: position.x, top: position.y, bottom: "auto" } : undefined}>
    <header onPointerDown={event => {
      if ((event.target as Element).closest("button")) return;
      const node = event.currentTarget; const rect = node.parentElement!.getBoundingClientRect();
      const dx = event.clientX - rect.left, dy = event.clientY - rect.top;
      node.setPointerCapture(event.pointerId);
      node.onpointermove = e => setPosition({ x: Math.max(0, Math.min(window.innerWidth - rect.width, e.clientX - dx)), y: Math.max(0, Math.min(window.innerHeight - rect.height, e.clientY - dy)) });
      node.onpointerup = () => { node.onpointermove = null; };
    }}><strong>{t("musicalTyping.title")}</strong><span>⌘/Ctrl ⇧ K</span><button aria-label={t("musicalTyping.close")} onClick={props.onClose}>×</button></header>
    <div className="musical-typing-target">{props.trackName} · {props.instrumentName}</div>
    {!props.instanceId && <p role="status">{t("musicalTyping.noInstrument")}</p>}
    {error && <p role="alert">{t("musicalTyping.error")}</p>}
    <div className="musical-typing-controls">
      <span>{t("musicalTyping.octave")} <button onClick={() => owner.setOctave(owner.octave - 1)}>Z −</button> <b>{owner.octave}</b> <button onClick={() => owner.setOctave(owner.octave + 1)}>X +</button></span>
      <span>{t("musicalTyping.velocity")} <button onClick={() => owner.setVelocity(owner.velocity - 8)}>C −</button> <b>{owner.velocity}</b> <button onClick={() => owner.setVelocity(owner.velocity + 8)}>V +</button></span>
      <button aria-pressed={owner.sustain} onClick={() => owner.setSustain(!owner.sustain)}>{t("musicalTyping.sustain")} ⇥</button>
    </div>
    <div className="musical-typing-keys">{TYPING_KEYS.map(([key, offset]) => {
      const black = [1, 3, 6, 8, 10].includes(offset % 12);
      return <button key={key} disabled={!props.instanceId} className={`${black ? "black" : "white"}${owner.activeNotes.has((owner.octave + 1) * 12 + offset) ? " pressed" : ""}`}
        aria-label={`${key.toUpperCase()} · MIDI ${(owner.octave + 1) * 12 + offset}`}
        onPointerDown={event => { event.preventDefault(); event.currentTarget.setPointerCapture(event.pointerId); owner.press(key); }}
        onPointerUp={() => owner.release(key)} onPointerCancel={() => owner.release(key)} onLostPointerCapture={() => owner.release(key)}
        onKeyDown={event => { if (event.key === "Enter") { event.preventDefault(); if (!event.repeat) owner.press(key); } }}
        onKeyUp={event => { if (event.key === "Enter") owner.release(key); }}
      ><span>{offset % 12 === 0 ? `C${owner.octave + Math.floor(offset / 12)}` : ""}</span><kbd>{key.toUpperCase()}</kbd></button>;
    })}</div>
    <p>{t("musicalTyping.help")}</p>
    <footer>{props.recordingSession ? t("musicalTyping.recording") : <><span>{t("musicalTyping.recordHint")}</span><button disabled={!props.instanceId || !props.onArm} onClick={props.onArm}>{t("musicalTyping.arm")}</button></>}</footer>
  </section>;
}
