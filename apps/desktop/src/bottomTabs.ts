/** Device requests resolve to the combined mixer and device editor. */
export type BottomTab = "mixer" | "device" | "piano" | "clip";

const BOTTOM_TAB_ORDER: readonly BottomTab[] = ["mixer", "clip", "piano"];

/**
 * Tabs that can actually work for the current selection. Unusable tabs are hidden, not shown
 * disabled: the piano roll needs a selected MIDI clip, the device chain a selected track, and
 * the mixer at least one track.
 */
export function availableBottomTabsFor(context: {
  hasTracks: boolean;
  hasSelectedTrack: boolean;
  selectedClipIsMidi: boolean;
  hasSelectedClip?: boolean;
}): BottomTab[] {
  return BOTTOM_TAB_ORDER.filter(tab => (
    tab === "mixer" ? context.hasTracks
      : tab === "clip" ? context.hasSelectedClip === true
      : context.selectedClipIsMidi
  ));
}

/** The tab to render: the requested one when available, else the first available, else none. */
export function resolveBottomTab(requested: BottomTab, available: readonly BottomTab[]): BottomTab | null {
  if (requested === "device" && available.includes("mixer")) return "mixer";
  if (available.includes(requested)) return requested;
  return available[0] ?? null;
}
