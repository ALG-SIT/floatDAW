import { useState } from "react";
import type { TrackDetail } from "../types";
import Knob, { formatPan } from "./Knob";
import PeakMeter from "./PeakMeter";
import { trackColor } from "./trackColors";

interface Props { track: TrackDetail; index: number; selected: boolean; gain: number; pan: number; meter?: [number, number]; onSelect: () => void; onMixChange: (type: "volume" | "pan", value: number) => void; onCommit: (type: "volume" | "pan") => void; onCancel: (type: "volume" | "pan") => void; onToggle: (type: "mute" | "solo") => void; onRename: (name: string) => void; onDelete: () => void; }
export default function TrackHeader({ track, index, selected, gain, pan, meter, onSelect, onMixChange, onCommit, onCancel, onToggle, onRename, onDelete }: Props) {
  const [editing, setEditing] = useState(false); const [menu, setMenu] = useState(false);
  return <article className={`track-header${selected ? " selected" : ""}`} onClick={onSelect} style={{ borderLeftColor: trackColor(index) }}>
    <div className="track-header-title">
      {editing ? <input autoFocus defaultValue={track.name} onClick={e => e.stopPropagation()} onBlur={e => { const name = e.target.value.trim(); if (name && name !== track.name) onRename(name); setEditing(false); }} onKeyDown={e => e.key === "Enter" && e.currentTarget.blur()} /> : <strong onDoubleClick={e => { e.stopPropagation(); setEditing(true); }}>{track.name}</strong>}
      <small>{track.kind.toUpperCase()}</small><button className="track-menu" onClick={e => { e.stopPropagation(); setMenu(!menu); }}>…</button>
      {menu && <button className="track-delete-menu" onClick={e => { e.stopPropagation(); onDelete(); setMenu(false); }}>Delete track</button>}
    </div>
    <div className="track-header-controls">
      <Knob size="small" value={gain} min={-60} max={6} defaultValue={0} label="Gain" format={v => `${v.toFixed(1)} dB`} onChange={v => onMixChange("volume", v)} onCommit={() => onCommit("volume")} onCancel={() => onCancel("volume")} />
      <Knob size="small" value={pan} min={-1} max={1} defaultValue={0} centerSnap label="Pan" format={formatPan} onChange={v => onMixChange("pan", v)} onCommit={() => onCommit("pan")} onCancel={() => onCancel("pan")} />
      <button className={track.mute ? "active" : ""} onClick={e => { e.stopPropagation(); onToggle("mute"); }}>M</button>
      <button className={track.solo ? "active" : ""} onClick={e => { e.stopPropagation(); onToggle("solo"); }}>S</button>
    </div><PeakMeter level={meter} orientation="horizontal" />
  </article>;
}
