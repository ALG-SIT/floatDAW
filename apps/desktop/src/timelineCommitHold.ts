import { useMemo } from "react";
import { useCommitHolds, type CommitHolds, type HoldApply } from "./commitHold";
import type { LoopRegionState } from "./commitPredictors";
import type { MarkerDetail, TrackDetail } from "./types";

/**
 * タイムラインが表示に使うバックエンド由来の値。確定直後の保持（`commitHold.ts`）を
 * この単位で重ね、リージョン・マーカー・ループ範囲を1か所で扱う。
 */
export interface TimelineProjection {
  tracks: TrackDetail[];
  projectTracks: TrackDetail[];
  markers: MarkerDetail[];
  loop: LoopRegionState;
}

/** `tracks` と `projectTracks` の両方へ同じ予測を重ねる（同じ配列なら1回だけ計算する）。 */
export function onTracks(apply: HoldApply<TrackDetail[]>): HoldApply<TimelineProjection> {
  return (projection) => {
    const tracks = apply(projection.tracks);
    const projectTracks = projection.projectTracks === projection.tracks ? tracks : apply(projection.projectTracks);
    return tracks === projection.tracks && projectTracks === projection.projectTracks
      ? projection : { ...projection, tracks, projectTracks };
  };
}

export function onMarkers(apply: HoldApply<MarkerDetail[]>): HoldApply<TimelineProjection> {
  return (projection) => {
    const markers = apply(projection.markers);
    return markers === projection.markers ? projection : { ...projection, markers };
  };
}

export function onLoop(apply: HoldApply<LoopRegionState>): HoldApply<TimelineProjection> {
  return (projection) => {
    const loop = apply(projection.loop);
    return loop === projection.loop ? projection : { ...projection, loop };
  };
}

export interface TimelineSourceProps {
  tracks: TrackDetail[];
  projectTracks: TrackDetail[];
  markers: MarkerDetail[];
  loopEnabled: boolean;
  loopStart: number;
  loopEnd: number;
}

/** タイムラインの props に確定後の姿を重ねる。`scope`（プロジェクト）が変わると全て破棄する。 */
export function useTimelineHolds(source: TimelineSourceProps, scope?: unknown): CommitHolds<TimelineProjection> {
  const { tracks, projectTracks, markers, loopEnabled, loopStart, loopEnd } = source;
  const projection = useMemo<TimelineProjection>(() => ({
    tracks, projectTracks, markers, loop: { enabled: loopEnabled, start: loopStart, end: loopEnd },
  }), [tracks, projectTracks, markers, loopEnabled, loopStart, loopEnd]);
  return useCommitHolds(projection, scope);
}
