import { useState } from "react";
import type { TrackDetail, ParameterMetadata } from "../types";
import { Icon } from "./Icon";
import Knob, { formatPan } from "./Knob";
import PeakMeter from "./PeakMeter";
import { TRACK_COLORS, trackColor } from "./trackColors";
import { getParamDisplayName } from "./PluginEditorPage";
import { useI18n } from "../i18n";

interface Props {
  track: TrackDetail;
  index: number;
  selected: boolean;
  gain: number;
  pan: number;
  isLast: boolean;
  armed?: boolean;
  inputSource?: string | null;
  inputDevices?: { id: string; name: string }[];
  onArm?: () => void;
  onInputSource?: (id: string) => void;
  onSelect: () => void;
  onMixChange: (type: "volume" | "pan", value: number) => void;
  onCommit: (type: "volume" | "pan", value?: number) => void;
  onCancel: (type: "volume" | "pan") => void;
  onToggle: (type: "mute" | "solo") => void;
  onRename: (name: string) => void;
  onDelete: () => void;
  onReorder: (toIndex: number) => void;
  customColor?: string;
  onColorChange?: (color: string) => void;
  expanded: boolean;
  onToggleExpand: () => void;
  parameterMetadata: ParameterMetadata[];
  onAddAutomationLane: (instanceId: string, paramId: string, defaultValue: number) => void;
  onClearAutomation: (instanceId: string, paramId: string) => void;
}

export default function TrackHeader({
  track,
  index,
  selected,
  gain,
  pan,
  isLast,
  armed,
  inputSource,
  inputDevices = [],
  onArm,
  onInputSource,
  onSelect,
  onMixChange,
  onCommit,
  onCancel,
  onToggle,
  onRename,
  onDelete,
  onReorder,
  customColor,
  onColorChange,
  expanded,
  onToggleExpand,
  parameterMetadata,
  onAddAutomationLane,
  onClearAutomation,
}: Props) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false);
  const [menu, setMenu] = useState(false);
  const [pickerOpen, setPickerOpen] = useState(false);

  const activeColor = customColor || trackColor(index);

  const automationCount = expanded ? (track.automation?.length ?? 0) : 0;
  // The input picker occupies its own row so long device names never overlap
  // the arrangement canvas. Keep this base height in sync with Timeline.
  const headerHeight = 80 + (automationCount * 60) + (expanded ? 24 : 0);

  return (
    <article
      className={`track-header${selected ? " selected" : ""}`}
      aria-label={t("track.headerAriaLabel", { name: track.name, kind: track.kind })}
      aria-current={selected ? "true" : undefined}
      onClick={onSelect}
      style={{ borderLeftColor: activeColor, height: `${headerHeight}px` }}
      draggable
      onDragStart={(e) => {
        e.dataTransfer.setData("text/plain", String(index));
        e.dataTransfer.effectAllowed = "move";
      }}
      onDragOver={(e) => {
        e.preventDefault();
        e.dataTransfer.dropEffect = "move";
      }}
      onDrop={(e) => {
        e.preventDefault();
        const fromIndexStr = e.dataTransfer.getData("text/plain");
        if (fromIndexStr) {
          const fromIndex = parseInt(fromIndexStr, 10);
          if (fromIndex !== index) {
            onReorder(index);
          }
        }
      }}
    >
      <div className="track-header-title">
        <div className="track-color-picker-container" style={{ position: "relative", display: "inline-block", marginRight: "6px" }}>
          <button
            className="track-color-chip"
            style={{
              width: "12px",
              height: "12px",
              borderRadius: "50%",
              backgroundColor: activeColor,
              border: "1px solid var(--line)",
              cursor: "pointer",
              padding: 0,
              display: "block"
            }}
            onClick={(e) => {
              e.stopPropagation();
              setPickerOpen(!pickerOpen);
            }}
            title={t("timeline.menuColor")}
            aria-label={t("track.chooseColor")}
          />
          {pickerOpen && (
            <div
              className="track-color-palette"
              style={{
                position: "absolute",
                top: "16px",
                left: 0,
                zIndex: 10,
                backgroundColor: "var(--surface-2)",
                border: "1px solid var(--line)",
                borderRadius: "4px",
                padding: "4px",
                display: "grid",
                gridTemplateColumns: "repeat(4, 1fr)",
                gap: "4px"
              }}
              onClick={(e) => e.stopPropagation()}
            >
              {TRACK_COLORS.map((c) => (
                <button
                  key={c}
                  style={{
                    width: "16px",
                    height: "16px",
                    borderRadius: "50%",
                    backgroundColor: c,
                    border: "none",
                    cursor: "pointer"
                  }}
                  onClick={() => {
                    onColorChange?.(c);
                    setPickerOpen(false);
                  }}
                  aria-label={t("track.colorSwatch", { color: c })}
                />
              ))}
            </div>
          )}
        </div>
        {editing ? (
          <input
            autoFocus
            defaultValue={track.name}
            onClick={(e) => e.stopPropagation()}
            onBlur={(e) => {
              const name = e.target.value.trim();
              if (name && name !== track.name) onRename(name);
              setEditing(false);
            }}
            onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
          />
        ) : (
          <strong onDoubleClick={(e) => { e.stopPropagation(); setEditing(true); }}>
            {track.name}
          </strong>
        )}
        <small>{track.kind.toUpperCase()}</small>
        <button
          className="track-menu"
          aria-label={t("track.moreActionsAriaLabel", { name: track.name })}
          aria-expanded={menu}
          onClick={(e) => {
            e.stopPropagation();
            setMenu(!menu);
          }}
        >
          <Icon name="more" />
        </button>
        {menu && (
          <div
            className="track-context-menu"
            onClick={(e) => e.stopPropagation()}
          >
            <button
              onClick={() => {
                setEditing(true);
                setMenu(false);
              }}
            >
              {t("track.rename")}
            </button>
            <button
              onClick={() => {
                setPickerOpen(true);
                setMenu(false);
              }}
            >
              {t("track.changeColor")}
            </button>
            <button
              className="track-delete-item"
              onClick={() => {
                onDelete();
                setMenu(false);
              }}
            >
              {t("track.delete")}
            </button>
          </div>
        )}
      </div>
      <div className="track-header-controls">
        <div className="track-mix-knobs">
          <Knob size="small" label={`${track.name}, ${t("track.gain")}`} value={gain} min={-60} max={6} step={0.5} defaultValue={0}
            format={value => `${value.toFixed(1)} dB`} onChange={value => onMixChange("volume", value)} onCommit={value => onCommit("volume", value)} onCancel={() => onCancel("volume")} />
          <Knob size="small" label={`${track.name}, ${t("track.panLabel")}`} value={pan} min={-1} max={1} step={0.01} defaultValue={0} centerSnap
            format={formatPan} onChange={value => onMixChange("pan", value)} onCommit={value => onCommit("pan", value)} onCancel={() => onCancel("pan")} />
        </div>
        <button
          className={track.mute ? "active" : ""}
          aria-label={`${track.name}, ${t("contextInspector.track.muteLabel")}`}
          aria-pressed={track.mute}
          onClick={(e) => {
            e.stopPropagation();
            onToggle("mute");
          }}
        >
          M
        </button>
        <button
          className={track.solo ? "active" : ""}
          aria-label={`${track.name}, ${t("contextInspector.track.soloLabel")}`}
          aria-pressed={track.solo}
          onClick={(e) => {
            e.stopPropagation();
            onToggle("solo");
          }}
        >
          S
        </button>
        <button
          className={expanded ? "active" : ""}
          title={t("automation.toggle")}
          aria-label={`${track.name}, ${t("automation.toggle")}`}
          aria-pressed={expanded}
          onClick={(e) => {
            e.stopPropagation();
            onToggleExpand();
          }}
          style={{ width: "20px", fontWeight: "bold" }}
        >
          A
        </button>
        {(track.kind === "audio" || track.kind === "midi") && (
          <button
            aria-label={t("track.armAriaLabel", { name: track.name })}
            className={armed ? "record-arm active" : "record-arm"}
            onClick={(e) => {
              e.stopPropagation();
              onArm?.();
            }}
          >
            <Icon name="record" size={10} />
          </button>
        )}
        {(track.kind === "audio" || track.kind === "midi") && (
          <select
            className="track-input-select"
            aria-label={t("track.inputAriaLabel", { name: track.name })}
            value={inputSource ?? ""}
            onClick={(e) => e.stopPropagation()}
            onChange={(e) => onInputSource?.(e.target.value)}
          >
            <option value="">{t("track.defaultInput")}</option>
            {inputDevices
              .filter((device) =>
                track.kind === "midi"
                  ? device.id.startsWith("midir:")
                  : !device.id.startsWith("midir:")
              )
              .map((device) => (
                <option key={device.id} value={device.id}>
                  {device.name}
                </option>
              ))}
          </select>
        )}
        <div
          className="track-reorder-buttons"
          style={{ display: "none" }} /* Hide original reorder buttons since we have DnD */
        >
          <button
            style={{ padding: "0 4px", fontSize: "10px", height: "14px", lineHeight: "1" }}
            disabled={index === 0}
            onClick={(e) => {
              e.stopPropagation();
              onReorder(index - 1);
            }}
          >
            ▲
          </button>
          <button
            style={{ padding: "0 4px", fontSize: "10px", height: "14px", lineHeight: "1" }}
            disabled={isLast}
            onClick={(e) => {
              e.stopPropagation();
              onReorder(index + 1);
            }}
          >
            ▼
          </button>
        </div>
      </div>
      <PeakMeter trackId={track.track_id} orientation="horizontal" />
      {expanded && (
        <div className="track-automation-headers" style={{ borderTop: "1px solid var(--line)", padding: "4px 8px 4px 12px", background: "var(--surface-2)" }}>
          {(track.automation ?? []).map((lane, index) => {
            const paramId = lane.target.param_id;
            const instanceId = lane.target.instance_id;
            const fullId = `${instanceId}:${paramId}`;
            const metadataIndex = parameterMetadata.findIndex((m) => m.id === fullId);
            const meta = metadataIndex >= 0 ? parameterMetadata[metadataIndex] : undefined;
            const label = getParamDisplayName(
              "external",
              "",
              paramId,
              meta ? `${meta.name}` : paramId,
              t,
              metadataIndex >= 0 ? metadataIndex + 1 : index + 1,
            );
            const rangeStr = meta ? `[${meta.minimum}..${meta.maximum}]` : "[0..1]";
            
            return (
              <div key={lane.id} className="automation-lane-header" style={{ height: "60px", display: "flex", flexDirection: "column", justifyContent: "center", borderBottom: "1px solid var(--line)" }}>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <strong style={{ fontSize: "10px", color: "var(--text-primary)" }}>{label}</strong>
                  <span style={{ fontSize: "8px", color: "var(--text-secondary)" }}>{rangeStr}</span>
                </div>
                <div style={{ display: "flex", gap: "8px", marginTop: "4px" }}>
                  <button
                    onClick={(e) => {
                      e.stopPropagation();
                      if (window.confirm(t("automation.clearConfirm"))) {
                        onClearAutomation(instanceId, paramId);
                      }
                    }}
                    style={{ fontSize: "8px", padding: "2px 4px", background: "var(--surface-2)", border: "none", borderRadius: "2px", color: "var(--text-primary)", cursor: "pointer" }}
                  >
                    {t("automation.clear")}
                  </button>
                </div>
              </div>
            );
          })}
          <div style={{ marginTop: "4px" }}>
            <select
              aria-label={t("automation.paramSelect")}
              value=""
              onChange={(e) => {
                const val = e.target.value;
                if (!val) return;
                const [instId, pId] = val.split(":");
                const effect = track.effects.find((eff) => eff.id === instId);
                const currentVal = effect ? (effect.params[pId] ?? 0.5) : 0.5;
                onAddAutomationLane(instId, pId, currentVal);
              }}
              style={{ fontSize: "9px", width: "100%", background: "var(--surface-1)", color: "var(--text-primary)", border: "1px solid var(--line)", padding: "2px" }}
            >
              <option value="">{t("automation.paramSelect")}</option>
              {track.effects.flatMap((effect) => {
                return Object.keys(effect.params).filter(pId => {
                  const alreadyExists = (track.automation ?? []).some(lane => lane.target.instance_id === effect.id && lane.target.param_id === pId);
                  return !alreadyExists;
                }).map((pId) => {
                  const fullId = `${effect.id}:${pId}`;
                  const meta = parameterMetadata.find((m) => m.id === fullId);
                  const label = meta ? `${effect.plugin_id.id} - ${meta.name}` : `${effect.plugin_id.id} - ${pId}`;
                  return (
                    <option key={fullId} value={fullId}>
                      {label}
                    </option>
                  );
                });
              })}
            </select>
          </div>
        </div>
      )}
    </article>
  );
}
