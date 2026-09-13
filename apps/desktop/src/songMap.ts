import type { DesktopState } from './types';
import { clipEndSample, beatTickToSample, sampleToBeatTick, meterPosition, type Viewport } from './renderer';

export interface SongSection { id: string; name: string; start: number; end: number; startLabel: string; endLabel: string }

/** Uses the shared Core-projected tempo/meter boundary; section ranges are view state only. */
export function songMap(project: Pick<DesktopState, "tracks" | "markers" | "tempo_changes" | "tempo_bpm" | "meter_segments" | "sample_rate">): { sections: SongSection[]; end: number; timebase: Viewport } {
  const timebase: Viewport = {
    startSample: 0, endSample: 1, widthPx: 1, heightPx: 1, laneHeightPx: 1, dpr: 1,
    trackCount: project.tracks.length, sampleRate: project.sample_rate, tempoBpm: project.tempo_bpm,
    tempoChanges: project.tempo_changes, meterSegments: project.meter_segments,
  };
  const markers = project.markers.map(marker => ({ ...marker, sample: marker.position.type === "musical" ? beatTickToSample(marker.position.start, timebase) : marker.position.start }))
    .sort((a, b) => a.sample - b.sample || a.id.localeCompare(b.id));
  const lastMarker = markers.at(-1)?.sample ?? 0;
  const end = Math.max(project.sample_rate * 4, ...project.tracks.flatMap(track => track.clips.map(clip => clipEndSample(clip, timebase))), lastMarker + project.sample_rate);
  const label = (sample: number) => {
    const position = meterPosition(sampleToBeatTick(sample, timebase), project.meter_segments ?? []);
    return `${position.bar}.${position.beat}`;
  };
  const sections = markers.map(marker => {
    // Coincident markers refer to the same interval rather than producing zero-width targets.
    const next = markers.find(candidate => candidate.sample > marker.sample)?.sample ?? end;
    return { id: marker.id, name: marker.name, start: marker.sample, end: next, startLabel: label(marker.sample), endLabel: label(next) };
  });
  return { sections, end, timebase };
}
