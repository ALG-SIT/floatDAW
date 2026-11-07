export const TRACK_COLORS = ["#c48872", "#c6a66b", "#91a38a", "#8d9fba", "#a496b5", "#bb9199", "#7ba5a1", "#ae9985"];
export const trackColor = (index: number) => TRACK_COLORS[index % TRACK_COLORS.length];

/** UI-only preferences, keyed by stable track ID (the existing localStorage contract). */
export type TrackColors = Readonly<Record<string, string>>;

export function resolveTrackColor(trackId: string, colors?: TrackColors): string {
  if (colors?.[trackId]) return colors[trackId];
  // Deterministic across filtering, reordering and reload without persisted musical state.
  let hash = 0;
  for (let i = 0; i < trackId.length; i++) hash = (Math.imul(hash, 31) + trackId.charCodeAt(i)) >>> 0;
  return trackColor(hash);
}

export function resolveClipColor(color: string | null | undefined, trackId: string, colors?: TrackColors): string {
  return color || resolveTrackColor(trackId, colors);
}
