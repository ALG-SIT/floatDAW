import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Batch, PluginCatalogEntry, TrackDetail } from "./types";

export interface TrackSelection {
  ids: ReadonlySet<string>;
  active: string | null;
  anchor: string | null;
}
export type TrackSelectionModifiers = Pick<MouseEvent, "shiftKey" | "metaKey" | "ctrlKey">;
const emptySelection = (): TrackSelection => ({ ids: new Set(), active: null, anchor: null });

/** Range order belongs to the clicked surface, which may differ from project order. */
export function selectTrack(previous: TrackSelection, id: string, modifiers: TrackSelectionModifiers, order: readonly string[]): TrackSelection {
  const toggle = modifiers.metaKey || modifiers.ctrlKey;
  const anchorIndex = previous.anchor ? order.indexOf(previous.anchor) : -1;
  const index = order.indexOf(id);
  if (index < 0) return previous;
  if (modifiers.shiftKey && anchorIndex >= 0) {
    const range = order.slice(Math.min(index, anchorIndex), Math.max(index, anchorIndex) + 1);
    return { ids: new Set(toggle ? [...previous.ids, ...range] : range), active: id, anchor: previous.anchor };
  }
  const ids = new Set(toggle ? previous.ids : []);
  if (toggle && ids.has(id)) ids.delete(id); else ids.add(id);
  return { ids, active: id, anchor: id };
}

export function pruneTrackSelection(previous: TrackSelection, order: readonly string[]): TrackSelection {
  const valid = new Set(order);
  const ids = new Set([...previous.ids].filter(id => valid.has(id)));
  const active = previous.active && valid.has(previous.active) ? previous.active : order.find(id => ids.has(id)) ?? null;
  const anchor = previous.anchor && valid.has(previous.anchor) ? previous.anchor : null;
  return ids.size === previous.ids.size && active === previous.active && anchor === previous.anchor ? previous : { ids, active, anchor };
}

export function useTrackSelection(tracks: TrackDetail[], projectPath: string | undefined, primaryClipId: string | null = null) {
  const [stored, setStored] = useState<{ path: string | undefined; selection: TrackSelection }>(() => ({ path: projectPath, selection: emptySelection() }));
  const selection = stored.path === projectPath ? pruneTrackSelection(stored.selection, tracks.map(t => t.track_id)) : emptySelection();
  useEffect(() => {
    setStored(previous => {
      const next = previous.path === projectPath ? pruneTrackSelection(previous.selection, tracks.map(t => t.track_id)) : emptySelection();
      return next === previous.selection && previous.path === projectPath ? previous : { path: projectPath, selection: next };
    });
  }, [tracks, projectPath]);
  // Follow the committed owner, not an optimistic drag destination. A rejected
  // move leaves the owner unchanged, and Undo/Redo follow the same path.
  const previousOwner = useRef<{ path?: string; clip: string; track: string } | null>(null);
  useLayoutEffect(() => {
    const owner = primaryClipId && tracks.find(track => track.clips.some(clip => clip.clip_id === primaryClipId))?.track_id;
    const previous = previousOwner.current;
    previousOwner.current = owner && primaryClipId ? { path: projectPath, clip: primaryClipId, track: owner } : null;
    if (!owner || !previous || previous.path !== projectPath || previous.clip !== primaryClipId || previous.track === owner) return;
    setStored(current => current.path === projectPath && current.selection.active === previous.track
      ? { path: projectPath, selection: { ids: new Set([owner]), active: owner, anchor: owner } }
      : current);
  }, [tracks, projectPath, primaryClipId]);
  const focus = useCallback((id: string | null) => {
    setStored(previous => {
      const current = previous.path === projectPath ? previous.selection : emptySelection();
      return { path: projectPath, selection: id === null ? emptySelection() : { ids: current.ids.has(id) ? current.ids : new Set([id]), active: id, anchor: id } };
    });
  }, [projectPath]);
  const select = (id: string, modifiers: TrackSelectionModifiers, order: readonly string[]) => {
    setStored(previous => ({ path: projectPath, selection: selectTrack(previous.path === projectPath ? previous.selection : emptySelection(), id, modifiers, order) }));
  };
  const selectAll = (visible: readonly TrackDetail[], focusedId: string) => {
    const ids = new Set(visible.filter(track => track.kind !== "master").map(track => track.track_id));
    const active = ids.has(focusedId) ? focusedId : ids.values().next().value ?? null;
    setStored({ path: projectPath, selection: { ids, active, anchor: active } });
  };
  return { ...selection, focus, select, selectAll };
}

/** Controls retain the selection. The strip name is also an explicit selection target. */
export function isTrackControl(target: EventTarget | null): boolean {
  return target instanceof Element && Boolean(target.closest('button:not(.strip-name), input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="slider"], [role="spinbutton"], summary, [role="menu"], [role="dialog"]'));
}

export function bulkTrackTargets(tracks: TrackDetail[], selected: ReadonlySet<string>, clicked: string): TrackDetail[] {
  return tracks.filter(t => selected.has(clicked) ? selected.has(t.track_id) : t.track_id === clicked);
}

export function makeBulkTrackToggle(tracks: TrackDetail[], selected: ReadonlySet<string>, clicked: TrackDetail, type: "mute" | "solo", label: string): Batch {
  return { label, commands: bulkTrackTargets(tracks, selected, clicked.track_id).map(t => ({ kind: "set_track_param", payload: { track: t.track_id, value: { type, value: !clicked[type] } } })) };
}

/** Effects only: instruments must pass through the focused-track replacement path. */
export function makeBulkPluginInsert(tracks: TrackDetail[], selected: ReadonlySet<string>, clicked: string, plugin: Pick<PluginCatalogEntry, "id" | "role">, label: string, uuid: () => string = () => crypto.randomUUID()): Batch {
  if (plugin.role === "instrument") throw new Error("Instrument insertion is limited to the focused track");
  return { label, commands: bulkTrackTargets(tracks, selected, clicked).filter(t => plugin.role !== "midi_effect" || t.kind === "midi").map(t => ({ kind: "insert_effect", payload: { track: t.track_id, instance: uuid(), plugin_id: plugin.id, at: t.effects.length } })) };
}
