import { DEFAULT_AUTOMATION_LANE_HEIGHT, MIN_AUTOMATION_LANE_HEIGHT, MAX_AUTOMATION_LANE_HEIGHT } from "../automationLaneHeight";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTrackReorderDrag } from "../useTrackReorderDrag";
import { isTrackControl, type TrackSelectionModifiers } from "../trackSelection";
import { createPortal } from "react-dom";
import type { AutomationTarget, TrackDetail, ParameterMetadata } from "../types";
import { Icon } from "./Icon";
import Knob from "./Knob";
import { PAN_ENTRY, formatPan, panToPercent } from "../panUnits";
import { dbToUnit, FADER_MIN_DB, formatDb, unitToDb } from "./dbMapping";
import PeakMeter from "./PeakMeter";
import { TRACK_COLORS, trackColor } from "./trackColors";
import { getParamDisplayName } from "./PluginEditorPage";
import { useI18n } from "../i18n";
import { automationTargetDetails } from "../automationTarget";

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
  onInputSource?: (id: string | null) => void;
  onSelect: (modifiers: TrackSelectionModifiers) => void;
  active?: boolean;
  onDuplicate?: () => void;
  onCreateGroup?: () => void;
  onUngroup?: () => void;
  groupCollapsed?: boolean;
  onToggleGroup?: () => void;
  groupMember?: boolean;
  busy?: boolean;
  onMixChange: (type: "volume" | "pan", value: number) => void;
  onCommit: (type: "volume" | "pan", value?: number) => void;
  onCancel: (type: "volume" | "pan") => void;
  onToggle: (type: "mute" | "solo") => void;
  onRename: (name: string) => void;
  onDelete: () => void;
  onReorder: (trackId: string, toIndex: number) => void;
  customColor?: string;
  onColorChange?: (color: string) => void;
  automationLaneHeights?: Record<string, number>;
  onResizeAutomationLane?: (id: string, height: number) => void;
  expanded: boolean;
  onToggleExpand: () => void;
  parameterMetadata: ParameterMetadata[];
  onAddAutomationLane: (target: AutomationTarget, defaultValue: number) => void;
  onClearAutomation: (instanceId: string, paramId: string) => void;
}

type ParameterMetadataIndex = ReadonlyMap<string, ReadonlyMap<string, ParameterMetadata>>;
const parameterMetadataIndexes = new WeakMap<ParameterMetadata[], ParameterMetadataIndex>();

function indexParameterMetadata(metadata: ParameterMetadata[]): ParameterMetadataIndex {
  const cached = parameterMetadataIndexes.get(metadata);
  if (cached) return cached;
  const indexed = new Map<string, Map<string, ParameterMetadata>>();
  for (const item of metadata) {
    const separator = item.id.indexOf(":");
    if (separator <= 0 || separator === item.id.length - 1) continue;
    const instanceId = item.id.slice(0, separator);
    const parameters = indexed.get(instanceId) ?? new Map<string, ParameterMetadata>();
    parameters.set(item.id.slice(separator + 1), item);
    indexed.set(instanceId, parameters);
  }
  parameterMetadataIndexes.set(metadata, indexed);
  return indexed;
}

export default function TrackHeader({
  track,
  index,
  selected,
  active = selected,
  onDuplicate,
  onCreateGroup, onUngroup, groupCollapsed, onToggleGroup, groupMember,
  busy = false,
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
  automationLaneHeights = {},
  onResizeAutomationLane,
  expanded,
  onToggleExpand,
  parameterMetadata,
  onAddAutomationLane,
  onClearAutomation,
}: Props) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false);
  const reorderDrag = useTrackReorderDrag({ trackId: track.track_id, busy, onReorder });
  const [menu, setMenu] = useState(false);
  const [confirmUngroup, setConfirmUngroup] = useState(false);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [automationPickerOpen, setAutomationPickerOpen] = useState(false);
  const [automationSearch, setAutomationSearch] = useState("");
  const [automationPickerPosition, setAutomationPickerPosition] = useState({ top: 8, left: 8 });
  // Lane whose "clear automation" is awaiting an inline confirm (undoable via CommandBus, but destructive enough for two steps).
  const [clearingLane, setClearingLane] = useState<string | null>(null);
  const isCancellingRef = useRef(false);
  const colorTriggerRef = useRef<HTMLButtonElement>(null);
  const colorPaletteRef = useRef<HTMLDivElement>(null);
  const menuTriggerRef = useRef<HTMLElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const renameInputRef = useRef<HTMLInputElement>(null);
  const automationPickerTriggerRef = useRef<HTMLButtonElement>(null);
  const automationPickerRef = useRef<HTMLDivElement>(null);
  const automationPickerSearchRef = useRef<HTMLInputElement>(null);

  useEffect(() => { if (!menu) setConfirmUngroup(false); }, [menu]);

  useLayoutEffect(() => {
    if (!menu && !pickerOpen) return;
    const popupRef = menu ? menuRef : colorPaletteRef;
    const triggerRef = menu ? menuTriggerRef : colorTriggerRef;
    const positionPopover = () => {
      const popup = popupRef.current;
      const trigger = triggerRef.current;
      if (!popup || !trigger) return;
      // DOMRects use client pixels; fixed offsets under html/body CSS zoom use CSS
      // pixels. Measure/clamp in client space, then convert the final offsets.
      const zoom = (Number.parseFloat(getComputedStyle(document.documentElement).zoom) || 1)
        * (Number.parseFloat(getComputedStyle(document.body).zoom) || 1);
      const width = Math.max(0, window.innerWidth - 16);
      const height = Math.max(0, window.innerHeight - 16);
      popup.style.minWidth = `${Math.min(menu ? 130 : 0, width / zoom)}px`;
      popup.style.maxWidth = `${width / zoom}px`;
      popup.style.maxHeight = `${height / zoom}px`;
      const anchor = trigger.getBoundingClientRect();
      const rect = popup.getBoundingClientRect();
      const below = anchor.bottom + 4;
      const top = below + rect.height <= window.innerHeight - 8
        ? below : anchor.top - rect.height - 4;
      const left = menu ? anchor.right - rect.width : anchor.left;
      popup.style.left = `${Math.max(8, Math.min(left, window.innerWidth - rect.width - 8)) / zoom}px`;
      popup.style.top = `${Math.max(8, Math.min(top, window.innerHeight - rect.height - 8)) / zoom}px`;
    };
    const onScroll = (event: Event) => {
      if (event.target instanceof Node && popupRef.current?.contains(event.target)) return;
      positionPopover();
    };
    positionPopover();
    window.addEventListener("resize", positionPopover);
    document.addEventListener("scroll", onScroll, true);
    return () => {
      window.removeEventListener("resize", positionPopover);
      document.removeEventListener("scroll", onScroll, true);
    };
  }, [menu, pickerOpen]);

  useEffect(() => {
    if (!pickerOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setPickerOpen(false);
        colorTriggerRef.current?.focus();
      }
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (
        !(target instanceof Node) ||
        colorPaletteRef.current?.contains(target) ||
        colorTriggerRef.current?.contains(target)
      ) return;
      setPickerOpen(false);
    };
    const onFocusIn = (event: FocusEvent) => {
      const target = event.target;
      if (
        target instanceof Node &&
        !colorPaletteRef.current?.contains(target) &&
        !colorTriggerRef.current?.contains(target)
      ) {
        setPickerOpen(false);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("focusin", onFocusIn);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("focusin", onFocusIn);
    };
  }, [pickerOpen]);

  useEffect(() => {
    if (!menu) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setMenu(false);
        menuTriggerRef.current?.focus();
      }
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (
        !(target instanceof Node) ||
        menuRef.current?.contains(target) ||
        menuTriggerRef.current === target
      ) return;
      setMenu(false);
    };
    const onFocusIn = (event: FocusEvent) => {
      const target = event.target;
      if (
        target instanceof Node &&
        !menuRef.current?.contains(target) &&
        menuTriggerRef.current !== target
      ) {
        setMenu(false);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("focusin", onFocusIn);
    menuRef.current?.querySelector<HTMLButtonElement>("button")?.focus();
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("focusin", onFocusIn);
    };
  }, [menu]);

  useEffect(() => {
    if (!automationPickerOpen) return;
    const trigger = automationPickerTriggerRef.current;
    const positionPicker = () => {
      const rect = trigger?.getBoundingClientRect();
      if (!rect) return;
      const pickerWidth = Math.min(360, window.innerWidth - 16);
      const pickerHeight = 88;
      const top = rect.bottom + pickerHeight + 6 <= window.innerHeight - 8
        ? rect.bottom + 6
        : Math.max(8, rect.top - pickerHeight - 6);
      setAutomationPickerPosition({
        top,
        left: Math.max(8, Math.min(rect.left, window.innerWidth - pickerWidth - 8)),
      });
    };
    positionPicker();
    automationPickerSearchRef.current?.focus();
    const closePicker = () => setAutomationPickerOpen(false);
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      closePicker();
      trigger?.focus();
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)
        || automationPickerRef.current?.contains(target)
        || trigger?.contains(target)) return;
      closePicker();
    };
    const onFocusIn = (event: FocusEvent) => {
      const target = event.target;
      if (target instanceof Node
        && !automationPickerRef.current?.contains(target)
        && !trigger?.contains(target)) closePicker();
    };
    const onScroll = (event: Event) => {
      if (event.target instanceof Node && automationPickerRef.current?.contains(event.target)) return;
      closePicker();
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("focusin", onFocusIn);
    document.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", positionPicker);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("focusin", onFocusIn);
      document.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", positionPicker);
    };
  }, [automationPickerOpen]);

  useEffect(() => {
    if (!clearingLane) return;
    const timer = window.setTimeout(() => setClearingLane(null), 5000);
    return () => window.clearTimeout(timer);
  }, [clearingLane]);

  const activeColor = customColor || trackColor(index);

  // The expanded automation-picker trigger occupies a row in the track layout;
  // keep this reserved height in sync with Timeline. Its popover is portaled.
  const headerHeight = 80 + (expanded ? (track.automation ?? []).reduce((sum, lane) => sum + (automationLaneHeights[lane.id] ?? DEFAULT_AUTOMATION_LANE_HEIGHT), 0) : 0) + (expanded ? 40 : 0);
  const automationTargets = useMemo(() => {
    if (!expanded || !automationPickerOpen) return [];
    const indexedMetadata = indexParameterMetadata(parameterMetadata);
    const targets: Array<{ value: string; target: AutomationTarget; defaultValue: number; label: string }> = [];
    const existing = new Set((track.automation ?? []).map((lane) => {
      if (lane.target.kind === "track_fader") return `native:fader:${lane.target.track}`;
      if (lane.target.kind === "track_pan") return `native:pan:${lane.target.track}`;
      return `plugin:${lane.target.instance_id}:${lane.target.param_id}`;
    }));
    if (!existing.has(`native:fader:${track.track_id}`)) {
      targets.push({ value: "native:fader", target: { kind: "track_fader", track: track.track_id }, defaultValue: track.gain_db, label: t("track.gain") });
    }
    if (!existing.has(`native:pan:${track.track_id}`)) {
      targets.push({ value: "native:pan", target: { kind: "track_pan", track: track.track_id }, defaultValue: track.pan, label: t("track.panLabel") });
    }
    for (const effect of track.effects) {
      const effectMetadata = indexedMetadata.get(effect.id);
      const paramIds = new Set([...Object.keys(effect.params), ...(effectMetadata?.keys() ?? [])]);
      for (const paramId of paramIds) {
        if (existing.has(`plugin:${effect.id}:${paramId}`)) continue;
        const meta = effectMetadata?.get(paramId);
        targets.push({
          value: `plugin:${effect.id}:${paramId}`,
          target: { kind: "plugin", instance_id: effect.id, stable_slot_id: effect.stable_slot_id, plugin_id: effect.plugin_id, param_id: paramId },
          defaultValue: effect.params[paramId] ?? meta?.default_value ?? 0.5,
          label: meta ? `${effect.plugin_id.id} - ${meta.name}` : `${effect.plugin_id.id} - ${paramId}`,
        });
      }
    }
    return targets;
  }, [automationPickerOpen, expanded, parameterMetadata, t, track]);
  const visibleAutomationTargets = useMemo(() => {
    const query = automationSearch.trim().toLocaleLowerCase();
    const matching = query
      ? automationTargets.filter((choice) => choice.label.toLocaleLowerCase().includes(query) || choice.value.toLocaleLowerCase().includes(query))
      : automationTargets;
    return matching.slice(0, 100);
  }, [automationSearch, automationTargets]);
  const automationTargetByValue = useMemo(() => new Map(automationTargets.map((choice) => [choice.value, choice])), [automationTargets]);

  return (
    <>
    <article
      ref={menuTriggerRef}
      {...reorderDrag}
      onContextMenu={event => { event.preventDefault(); setPickerOpen(false); setConfirmUngroup(false); setMenu(true); }}
      className={`track-header${selected ? " selected" : ""}`}
      aria-label={t("track.headerAriaLabel", { name: track.name, kind: track.kind })}
      aria-current={active ? "true" : undefined}
      aria-haspopup="menu"
      aria-expanded={menu}
      tabIndex={0}
      onClick={event => { if (!isTrackControl(event.target)) onSelect(event); }}
      onKeyDown={event => {
        if (event.target !== event.currentTarget) return;
        if (event.key === "Enter") { event.preventDefault(); onSelect(event); }
        else if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) { event.preventDefault(); setPickerOpen(false); setMenu(true); }
        else if (event.altKey && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
          event.preventDefault();
          if (!busy && ((event.key === "ArrowUp" && index > 0) || (event.key === "ArrowDown" && !isLast))) onReorder(track.track_id, index + (event.key === "ArrowUp" ? -1 : 1));
        }
      }}
      style={{ borderLeftColor: activeColor, height: `${headerHeight}px`, paddingLeft: groupMember ? 20 : undefined }}
      data-track-index={index}
      data-track-id={track.track_id}
      draggable={false}
      onDragStart={event => event.preventDefault()}
    >
      <div className="track-header-title">
        {onToggleGroup && <button type="button" aria-label={t(groupCollapsed ? "trackGroup.expand" : "trackGroup.collapse")} aria-expanded={!groupCollapsed} disabled={busy} onClick={onToggleGroup}>{groupCollapsed ? "▸" : "▾"}</button>}
        <div className="track-color-picker-container" style={{ position: "relative", display: "inline-block", marginRight: "6px" }}>
          <button
            ref={colorTriggerRef}
            type="button"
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
              setMenu(false);
              setPickerOpen((open) => !open);
            }}
            title={t("timeline.menuColor")}
            aria-label={t("track.chooseColor")}
            aria-expanded={pickerOpen}
            aria-haspopup="dialog"
            onKeyDown={(event) => {
              if (pickerOpen && event.key === "Tab" && !event.shiftKey) {
                event.preventDefault();
                colorPaletteRef.current?.querySelector<HTMLButtonElement>("button")?.focus();
              }
            }}
          />
          {pickerOpen && createPortal(
            <div
              ref={colorPaletteRef}
              className="track-color-palette"
              role="dialog"
              aria-label={t("track.chooseColor")}
              aria-modal="false"
              style={{
                position: "fixed",
                top: 0,
                left: 0,
                zIndex: 1000,
                boxSizing: "border-box",
                overflowY: "auto",
                backgroundColor: "var(--surface-2)",
                border: "1px solid var(--line)",
                borderRadius: "4px",
                padding: "4px",
                display: "grid",
                gridTemplateColumns: "repeat(4, 1fr)",
                gap: "4px"
              }}
              onMouseDown={(event) => {
                // Keep press-time focus stable until the swatch click;
                // genuine outside focus still dismisses the palette.
                if (event.button === 0) event.preventDefault();
              }}
              onKeyDown={(event) => {
                if (event.key !== "Tab") return;
                const swatches = event.currentTarget.querySelectorAll("button");
                if (event.shiftKey && event.target === swatches[0]) {
                  event.preventDefault();
                  colorTriggerRef.current?.focus();
                } else if (!event.shiftKey && event.target === swatches[swatches.length - 1]) {
                  setPickerOpen(false);
                  colorTriggerRef.current?.focus();
                }
              }}
              onClick={(e) => e.stopPropagation()}
            >
              {TRACK_COLORS.map((c) => (
                <button
                  key={c}
                  type="button"
                  tabIndex={0}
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
                    colorTriggerRef.current?.focus();
                  }}
                  aria-label={t("track.colorSwatch", { color: c })}
                />
              ))}
            </div>,
            document.body,
          )}
        </div>
        {editing ? (
          <input
            ref={renameInputRef}
            autoFocus
            defaultValue={track.name}
            aria-label={t("track.promptName")}
            onClick={(e) => e.stopPropagation()}
            onBlur={(e) => {
              if (isCancellingRef.current) {
                isCancellingRef.current = false;
                setEditing(false);
                return;
              }
              const name = e.target.value.trim();
              if (name && name !== track.name) onRename(name);
              setEditing(false);
            }}
            onKeyDown={(e) => {
              e.stopPropagation();
              e.nativeEvent?.stopImmediatePropagation?.();
              if (e.key === "Escape") {
                e.preventDefault();
                isCancellingRef.current = true;
                e.currentTarget.value = track.name;
                setEditing(false);
              } else if (e.key === "Enter") {
                e.preventDefault();
                const name = e.currentTarget.value.trim();
                if (name && name !== track.name) onRename(name);
                isCancellingRef.current = true;
                setEditing(false);
              }
            }}
            onKeyUp={(e) => {
              e.stopPropagation();
              e.nativeEvent?.stopImmediatePropagation?.();
            }}
            onKeyPress={(e) => {
              e.stopPropagation();
              e.nativeEvent?.stopImmediatePropagation?.();
            }}
          />
        ) : (
          <strong
            onDoubleClick={(e) => {
              e.stopPropagation();
              setPickerOpen(false);
              setMenu(false);
              isCancellingRef.current = false;
              setEditing(true);
            }}
          >
            {track.name}
          </strong>
        )}
        <small>{track.kind.toUpperCase()}</small>
        {menu && createPortal(
          <div
            ref={menuRef}
            className="track-context-menu"
            style={{ position: "fixed", overflowY: "auto" }}
            role="menu"
            aria-label={t("track.moreActionsAriaLabel", { name: track.name })}
            onPointerDownCapture={(event) => {
              // WebKit omits mousedown on disabled buttons but still blurs the
              // focused item. Cancel only that primary press's focus default.
              if (event.button === 0 && event.target instanceof Element && event.target.closest("button:disabled")) {
                event.preventDefault();
              }
            }}
            onMouseDown={(event) => {
              // Keep focus inside the menu until click. Actions remain onClick;
              // secondary presses and outside pointer/focus dismissal are intact.
              if (event.button === 0) event.preventDefault();
            }}
            onKeyDown={(event) => {
              if (event.key === "Tab") {
                // Resume native traversal from the trigger, rather than the
                // portal at the end of body (which can Tab out of the window).
                setMenu(false);
                menuTriggerRef.current?.focus();
                return;
              }
              if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return;
              event.preventDefault();
              event.stopPropagation();
              const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
              const current = items.findIndex(item => item === document.activeElement);
              const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
                : (current + (event.key === "ArrowDown" ? 1 : items.length - 1)) % items.length;
              items[next]?.focus();
            }}
            onClick={(e) => e.stopPropagation()}
          >
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setPickerOpen(false);
                setMenu(false);
                isCancellingRef.current = false;
                setEditing(true);
              }}
            >
              {t("track.rename")}
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setPickerOpen(true);
                setMenu(false);
              }}
            >
              {t("track.changeColor")}
            </button>
            {onDuplicate && track.kind !== "master" && <button type="button" role="menuitem" disabled={busy}
              onClick={() => { setMenu(false); onDuplicate(); }}>{t("trackBulk.duplicate")}</button>}
            {onCreateGroup && <button type="button" role="menuitem" disabled={busy} onClick={() => { setMenu(false); onCreateGroup(); }}>{t("trackGroup.create")}</button>}
            {onUngroup && <button type="button" role="menuitem" disabled={busy} onClick={() => {
              if (!confirmUngroup) { setConfirmUngroup(true); return; }
              setConfirmUngroup(false); setMenu(false); onUngroup();
            }}>{t(confirmUngroup ? "trackGroup.confirmUngroup" : "trackGroup.ungroup")}</button>}
            <hr role="separator" className="track-menu-divider" />
            <button
              type="button"
              role="menuitem"
              className="track-delete-item"
              onClick={() => {
                setMenu(false);
                onDelete();
              }}
            >
              {t("track.delete")}
            </button>
          </div>,
          document.body,
        )}
      </div>
      <div className="track-header-controls">
        <div className="track-mix-knobs">
          <Knob size="small" label={`${track.name}, ${t("track.gain")}`} value={gain} min={FADER_MIN_DB} max={6} step={0.5} defaultValue={0}
            taper={{ toUnit: dbToUnit, fromUnit: unitToDb }} tickValue={0}
            format={value => `${formatDb(value)} dB`} onChange={value => onMixChange("volume", value)} onCommit={value => onCommit("volume", value)} onCancel={() => onCancel("volume")} />
          <Knob size="small" label={`${track.name}, ${t("track.panLabel")}`} value={pan} min={-1} max={1} step={0.01} defaultValue={0} centerSnap
            format={formatPan} entry={PAN_ENTRY} onChange={value => onMixChange("pan", value)} onCommit={value => onCommit("pan", value)} onCancel={() => onCancel("pan")} />
        </div>
        <button
          disabled={busy}
          className={track.mute ? "active" : ""}
          title={t("contextInspector.track.muteLabel")}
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
          disabled={busy}
          className={track.solo ? "active" : ""}
          title={t("contextInspector.track.soloLabel")}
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
          data-testid="automation-toggle"
          title={t("automation.toggle")}
          aria-label={`${track.name}, ${t("automation.toggle")}`}
          aria-pressed={expanded}
          onClick={(e) => {
            e.stopPropagation();
            onToggleExpand();
          }}
          style={{ fontWeight: "bold" }}
        >
          A
        </button>
        {(track.kind === "audio" || track.kind === "midi") && (
          <button
            title={t(armed ? "track.disarmAriaLabel" : "track.armAriaLabel", { name: track.name })}
            aria-label={t(armed ? "track.disarmAriaLabel" : "track.armAriaLabel", { name: track.name })}
            aria-pressed={armed}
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
            title={inputDevices.find((device) => device.id === inputSource)?.name ?? t("track.defaultInput")}
            value={inputSource ?? ""}
            onClick={(e) => e.stopPropagation()}
            onChange={(e) => onInputSource?.(e.target.value || null)}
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
      </div>
      <PeakMeter trackId={track.track_id} orientation="horizontal" />
      {expanded && (
        <div className="track-automation-headers" style={{ position: "absolute", top: 80, left: 0, right: 0, padding: "0 8px 0 12px", background: "var(--surface-2)" }}>
          {(track.automation ?? []).map((lane, index) => {
            const { prefix, paramId, meta, metadataIndex, labelKey, minimum, maximum } =
              automationTargetDetails(lane.target, parameterMetadata);
            const label = labelKey ? t(labelKey) : getParamDisplayName(
              "external", "", paramId, meta?.name ?? paramId, t,
              metadataIndex >= 0 ? metadataIndex + 1 : index + 1,
            );
            // Pan lanes use the same integer -100..100 domain as every pan control; the command stays -1..1.
            const rangeStr = lane.target.kind === "track_pan" ? `[${panToPercent(minimum)}..${panToPercent(maximum)}]` : `[${minimum}..${maximum}]`;
            
            return (
              <div key={lane.id} className="automation-lane-header" style={{ height: automationLaneHeights[lane.id] ?? DEFAULT_AUTOMATION_LANE_HEIGHT, position: "relative", flexShrink: 0, display: "flex", flexDirection: "column", justifyContent: "center", borderBottom: "1px solid var(--line)" }}>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <strong style={{ fontSize: "12px", color: "var(--text-primary)" }}>{label}</strong>
                  <span style={{ fontSize: "10px", color: "var(--text-secondary)" }}>{rangeStr}</span>
                </div>
                <div style={{ display: "flex", gap: "8px", marginTop: "4px" }}>
                  {clearingLane === lane.id ? (
                    <span role="group" aria-label={t("automation.clear")} style={{ display: "flex", gap: "6px", alignItems: "center" }}
                      onKeyDown={(e) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); setClearingLane(null); } }}>
                      <span style={{ fontSize: "11px", color: "var(--text-secondary)" }}>{t("track.clearAutomationPrompt")}</span>
                      <button
                        autoFocus
                        className="automation-clear-confirm"
                        onClick={(e) => { e.stopPropagation(); setClearingLane(null); onClearAutomation(prefix, paramId); }}
                        style={{ fontSize: "11px", padding: "3px 8px", border: "1px solid var(--danger)", borderRadius: "3px", color: "var(--danger)", background: "var(--surface-2)", cursor: "pointer" }}
                      >{t("track.confirm")}</button>
                      <button
                        onClick={(e) => { e.stopPropagation(); setClearingLane(null); }}
                        style={{ fontSize: "11px", padding: "3px 8px", border: "1px solid var(--line)", borderRadius: "3px", color: "var(--text-primary)", background: "var(--surface-2)", cursor: "pointer" }}
                      >{t("track.cancel")}</button>
                    </span>
                  ) : (
                    <button
                      onClick={(e) => { e.stopPropagation(); setClearingLane(lane.id); }}
                      style={{ fontSize: "11px", padding: "3px 8px", background: "var(--surface-2)", border: "none", borderRadius: "3px", color: "var(--text-primary)", cursor: "pointer" }}
                    >
                      {t("automation.clear")}
                    </button>
                  )}
                </div>
                <div role="separator" tabIndex={0} aria-label={label} aria-orientation="horizontal"
                  aria-valuemin={MIN_AUTOMATION_LANE_HEIGHT} aria-valuemax={MAX_AUTOMATION_LANE_HEIGHT}
                  aria-valuenow={automationLaneHeights[lane.id] ?? DEFAULT_AUTOMATION_LANE_HEIGHT}
                  style={{ position: "absolute", bottom: -3, left: 0, right: 0, height: 6, cursor: "ns-resize", zIndex: 1, touchAction: "none" }}
                  onPointerDown={event => { event.stopPropagation(); event.preventDefault(); const startY = event.clientY; const startHeight = automationLaneHeights[lane.id] ?? DEFAULT_AUTOMATION_LANE_HEIGHT; const target = event.currentTarget; target.setPointerCapture(event.pointerId); const move = (e: PointerEvent) => onResizeAutomationLane?.(lane.id, startHeight + e.clientY - startY); const end = () => { target.removeEventListener("pointermove", move); target.removeEventListener("pointerup", end); target.removeEventListener("pointercancel", end); }; target.addEventListener("pointermove", move); target.addEventListener("pointerup", end); target.addEventListener("pointercancel", end); }}
                  onKeyDown={event => { if (event.key === "ArrowUp" || event.key === "ArrowDown") { event.preventDefault(); event.stopPropagation(); onResizeAutomationLane?.(lane.id, (automationLaneHeights[lane.id] ?? DEFAULT_AUTOMATION_LANE_HEIGHT) + (event.key === "ArrowUp" ? -10 : 10)); } }} />
              </div>
            );
          })}
          <div style={{ marginTop: "4px" }}>
            <button
              type="button"
              className="automation-picker-trigger"
              ref={automationPickerTriggerRef}
              aria-expanded={automationPickerOpen}
              onClick={(event) => {
                event.stopPropagation();
                setAutomationPickerOpen((open) => !open);
                setAutomationSearch("");
              }}
              style={{ fontSize: "11px", width: "100%", padding: "2px" }}
            >{t("automation.paramSelect")}</button>
          </div>
        </div>
      )}
    </article>
    {automationPickerOpen && createPortal(
      <div
        ref={automationPickerRef}
        className="automation-target-picker"
        role="dialog"
        aria-label={t("automation.paramSelect")}
        style={{
          position: "fixed", top: automationPickerPosition.top, left: automationPickerPosition.left,
          zIndex: 1000, boxSizing: "border-box", width: "min(360px, calc(100vw - 16px))",
          maxHeight: "min(240px, calc(100vh - 16px))", overflow: "auto", padding: "6px",
          display: "grid", gap: "4px", background: "var(--surface-1)", border: "1px solid var(--line)",
          boxShadow: "0 4px 16px var(--shadow-color)",
        }}
      >
        <input
          ref={automationPickerSearchRef}
          type="search"
          aria-label={t("automation.paramSelect")}
          placeholder={t("automation.paramSelect")}
          value={automationSearch}
          onChange={(event) => setAutomationSearch(event.target.value)}
          onClick={(event) => event.stopPropagation()}
        />
        <select
          aria-label={t("automation.paramSelect")}
          value=""
          onClick={(event) => event.stopPropagation()}
          onChange={(event) => {
            const choice = automationTargetByValue.get(event.target.value);
            if (choice) {
              onAddAutomationLane(choice.target, choice.defaultValue);
              setAutomationPickerOpen(false);
              automationPickerTriggerRef.current?.focus();
            }
          }}
          style={{ fontSize: "12px", width: "100%", background: "var(--surface-1)", color: "var(--text-primary)", border: "1px solid var(--line)", padding: "2px" }}
        >
          <option value="">{t("automation.paramSelect")}</option>
          {visibleAutomationTargets.map((choice) => <option key={choice.value} value={choice.value}>{choice.label}</option>)}
        </select>
      </div>,
      document.body,
    )}
    </>
  );
}
