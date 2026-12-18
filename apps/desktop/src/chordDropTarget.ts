/**
 * コードをドラッグしたときの、ポインタ下のトラック（MIDIリージョンの置き先）の判定。
 * Timeline.tsx の loopDrop と同じく、コンテナの矩形とトラック配置から求める。
 */
import { CLIP_BODY_INSET_PX } from "./renderer";

/** 画面（client）座標で表したトラックのリージョン帯。 */
export interface ChordDropTrack {
  trackId: string;
  kind: string;
  left: number;
  right: number;
  top: number;
  height: number;
}

export type ChordDropTrackAt = (clientX: number, clientY: number) => ChordDropTrack | null;

export function chordDropTrackAt(
  container: HTMLElement | null,
  layouts: readonly { trackId: string; top: number; height: number }[],
  tracks: readonly { track_id: string; kind: string }[],
  laneHeightPx: number,
  clientX: number,
  clientY: number,
): ChordDropTrack | null {
  const rect = container?.getBoundingClientRect();
  if (!container || !rect || !rect.width || !rect.height) return null;
  if (clientX < rect.left || clientX > rect.right || clientY < rect.top) return null;
  const scale = rect.width / (container.offsetWidth || rect.width);
  const localY = (clientY - rect.top) / scale;
  const layout = layouts.find(item => localY >= item.top && localY < item.top + item.height);
  const track = tracks.find(item => item.track_id === layout?.trackId);
  if (!layout || !track) return null;
  return {
    trackId: track.track_id,
    kind: track.kind,
    left: rect.left,
    right: rect.right,
    top: rect.top + (layout.top + CLIP_BODY_INSET_PX) * scale,
    height: (laneHeightPx - 2 * CLIP_BODY_INSET_PX) * scale,
  };
}
