import { useState } from "react";
import type { TrackDetail } from "../types";
import Knob, { formatPan } from "./Knob";
import PeakMeter from "./PeakMeter";
import { trackColor } from "./trackColors";
import { useI18n } from "../i18n";

interface Props { track: TrackDetail; index: number; selected: boolean; gain: number; pan: number; meter?: [number, number]; isLast: boolean; armed?: boolean; inputSource?: string | null; inputDevices?: { id: string; name: string }[]; onArm?: () => void; onInputSource?: (id: string) => void; onSelect: () => void; onMixChange: (type: "volume" | "pan", value: number) => void; onCommit: (type: "volume" | "pan") => void; onCancel: (type: "volume" | "pan") => void; onToggle: (type: "mute" | "solo") => void; onRename: (name: string) => void; onDelete: () => void; onReorder: (toIndex: number) => void; }
export default function TrackHeader({ track, index, selected, gain, pan, meter, isLast, armed, inputSource, inputDevices = [], onArm, onInputSource, onSelect, onMixChange, onCommit, onCancel, onToggle, onRename, onDelete, onReorder }: Props) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false); const [menu, setMenu] = useState(false);
  return <article className={`track-header${selected ? " selected" : ""}`} onClick={onSelect} style={{ borderLeftColor: trackColor(index) }}>
    <div className="track-header-title">
      {editing ? <input autoFocus defaultValue={track.name} onClick={e => e.stopPropagation()} onBlur={e => { const name = e.target.value.trim(); if (name && name !== track.name) onRename(name); setEditing(false); }} onKeyDown={e => e.key === "Enter" && e.currentTarget.blur()} /> : <strong onDoubleClick={e => { e.stopPropagation(); setEditing(true); }}>{track.name}</strong>}
      <small>{track.kind.toUpperCase()}</small><button className="track-menu" onClick={e => { e.stopPropagation(); setMenu(!menu); }}>…</button>
      {menu && <button className="track-delete-menu" onClick={e => { e.stopPropagation(); onDelete(); setMenu(false); }}>{t("track.delete")}</button>}
    </div>
    <div className="track-header-controls">
      <Knob size="small" value={gain} min={-60} max={6} defaultValue={0} label={t("track.gain")} format={v => `${v.toFixed(1)} dB`} onChange={v => onMixChange("volume", v)} onCommit={() => onCommit("volume")} onCancel={() => onCancel("volume")} />
      <Knob size="small" value={pan} min={-1} max={1} defaultValue={0} centerSnap label={t("track.pan")} format={formatPan} onChange={v => onMixChange("pan", v)} onCommit={() => onCommit("pan")} onCancel={() => onCancel("pan")} />
      <button className={track.mute ? "active" : ""} onClick={e => { e.stopPropagation(); onToggle("mute"); }}>M</button>
      <button className={track.solo ? "active" : ""} onClick={e => { e.stopPropagation(); onToggle("solo"); }}>S</button>
      {(track.kind === "audio" || track.kind === "midi") && <button aria-label={t("track.armAriaLabel", { name: track.name })} className={armed ? "record-arm active" : "record-arm"} onClick={e => { e.stopPropagation(); onArm?.(); }}>●</button>}
      {(track.kind === "audio" || track.kind === "midi") && <select aria-label={t("track.inputAriaLabel", { name: track.name })} value={inputSource ?? ""} onClick={e => e.stopPropagation()} onChange={e => onInputSource?.(e.target.value)}><option value="">{t("track.defaultInput")}</option>{inputDevices.filter(device => track.kind === "midi" ? device.id.startsWith("midir:") : !device.id.startsWith("midir:")).map(device => <option key={device.id} value={device.id}>{device.name}</option>)}</select>}
      <div className="track-reorder-buttons" style={{ display: "flex", flexDirection: "column", gap: "2px", marginLeft: "4px" }}>
        <button style={{ padding: "0 4px", fontSize: "10px", height: "14px", lineHeight: "1" }} disabled={index === 0} onClick={e => { e.stopPropagation(); onReorder(index - 1); }}>▲</button>
        <button style={{ padding: "0 4px", fontSize: "10px", height: "14px", lineHeight: "1" }} disabled={isLast} onClick={e => { e.stopPropagation(); onReorder(index + 1); }}>▼</button>
      </div>
    </div><PeakMeter level={meter} orientation="horizontal" />
  </article>;
}
