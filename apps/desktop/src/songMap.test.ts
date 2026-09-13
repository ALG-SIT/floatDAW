import { describe, expect, it } from 'vitest';
import { songMap } from './songMap';
import type { MarkerDetail, TempoChange } from './types';

const project = (markers: MarkerDetail[], tempo_changes: TempoChange[] = []) => ({ markers, tracks: [], sample_rate: 48000, tempo_bpm: 120, tempo_changes, meter_segments: [] });
describe('song map uses real markers and shared time projections', () => {
  it('does not invent sections for an empty project', () => expect(songMap(project([])).sections).toEqual([]));
  it('sorts mixed timebases across tempo changes, keeping coincident markers usable', () => {
    const result = songMap(project([
      { id: 'late', name: 'Chorus', position: { type: 'musical', start: 8 * 960000 } },
      { id: 'early', name: 'Intro', position: { type: 'absolute', start: 0 } },
      { id: 'same', name: 'Cue', position: { type: 'absolute', start: 0 } },
    ], [{ id: 'a', start_beat: 0, start_sample: 0, bpm: 120, curve: 'constant' }, { id: 'b', start_beat: 4 * 960000, start_sample: 96000, bpm: 60, curve: 'constant' }]));
    expect(result.sections.map(s => s.start)).toEqual([0, 0, 288000]);
    expect(result.sections[0].end).toBe(288000);
    expect(result.sections[1].end).toBe(288000);
    expect(result.sections[2].end).toBeGreaterThan(288000);
    expect(result.sections[2].startLabel).toBe('3.1');
  });
  it('labels a meter change without assuming every bar contains four beats', () => {
    const result = songMap({ ...project([{ id: 'a', name: 'Bridge', position: { type: 'musical', start: 7 * 960000 } }]),
      meter_segments: [{ id: 'm1', start_beat: 0, time_signature: { numerator: 4, denominator: 4 } }, { id: 'm2', start_beat: 4 * 960000, time_signature: { numerator: 3, denominator: 4 } }] });
    expect(result.sections[0].startLabel).toBe('3.1');
  });
});
