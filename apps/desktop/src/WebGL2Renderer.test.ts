// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { CLIP_CORNER_RADIUS_PX, drawTimelineRuler, timelineGridMarks, timelinePalette, WebGL2Renderer } from "./WebGL2Renderer";
import type { ClipDetail, TrackDetail } from "./types";

it("keeps a later clip body and waveform when a collapsed group has dense notes", () => {
  const view = {
    startSample: 0, endSample: 96_000, widthPx: 960, heightPx: 290,
    trackCount: 3, laneHeightPx: 80, sampleRate: 48_000, tempoBpm: 120, dpr: 1,
  };
  const uploads: Float32Array[] = [];
  const gl = {
    createShader: () => ({}), shaderSource: vi.fn(), compileShader: vi.fn(), getShaderParameter: () => true,
    createProgram: () => ({}), attachShader: vi.fn(), linkProgram: vi.fn(), getProgramParameter: () => true, deleteShader: vi.fn(),
    createVertexArray: () => ({}), createBuffer: () => ({}), bindVertexArray: vi.fn(), bindBuffer: vi.fn(), bufferData: vi.fn(),
    getAttribLocation: () => 0, enableVertexAttribArray: vi.fn(), vertexAttribPointer: vi.fn(), useProgram: vi.fn(),
    bufferSubData: (_target: number, _offset: number, vertices: Float32Array, start: number, length: number) => {
      uploads.push(vertices.slice(start, start + length));
    },
    clearColor: vi.fn(), clear: vi.fn(), drawArrays: vi.fn(),
  };
  const renderer = new WebGL2Renderer(
    { getContext: () => gl } as unknown as HTMLCanvasElement,
    { getContext: () => ({ clearRect: vi.fn(), fillText: vi.fn(), fillRect: vi.fn() }) } as unknown as HTMLCanvasElement,
  );
  const track = (id: string, kind: TrackDetail["kind"], clips: ClipDetail[]): TrackDetail => ({
    track_id: id, name: id, kind, clips, gain_db: 0, pan: 0, mute: false, solo: false,
    effects: [], plugin_health: [], automation: [],
  });
  const region = { extent: { type: "samples", len: 48_000 } as const, fades: { fade_in: null, fade_out: null }, gain_db: 0 };
  const midi: ClipDetail = {
    ...region, clip_id: "member", placement: { type: "absolute", start: 0 },
    content: { type: "midi", value: { local_start: 0, local_len: 1_920_000,
      notes: Array.from({ length: 32_000 }, (_, i) => ({ start: i * 60, len: 60, key: 60, velocity: 90 })) } },
  };
  const audio: ClipDetail = {
    ...region, clip_id: "audio", placement: { type: "absolute", start: 48_000 }, color: "#ff0000",
    content: { type: "audio", value: { media_id: "media", source_start: 0, source_len: 48_000, stretch: { type: "none" } } },
  };
  renderer.updatePeaks("audio", { mediaId: "media", startFrame: 0, endFrame: 48_000, bins: 1, data: new Float32Array([-0.5, 0.5]) });
  const laterClip = { ...audio, clip_id: "later", color: "#00ff00" };
  renderer.draw(view, [track("group", "bus", []), track("other", "audio", [audio]), track("later", "audio", [laterClip])], new Set(), new Map(), false, 0, 0,
    undefined, undefined, new Map([["group", [{ start: 0, end: 48_000,
      clips: [midi, { ...midi, clip_id: "member-2" }, { ...midi, clip_id: "member-3" }] }]]]));

  const palette = timelinePalette();
  const [scale, bias] = palette.clipTint;
  const body = [scale + bias, bias, bias, 1];
  const hasQuad = (color: number[], inRegion: (x: number, y: number) => boolean) => {
    const vertices = uploads[0];
    for (let i = 0; i < vertices.length; i += 36) {
      if (inRegion(vertices[i], vertices[i + 1]) && color.every((c, j) => vertices[i + 2 + j] === Math.fround(c))) return true;
    }
    return false;
  };
  const onAudioTracks = (x: number, y: number) => x >= 0 && y < 0.1;
  expect.soft(hasQuad(body, onAudioTracks)).toBe(true);
  expect.soft(hasQuad([bias, scale + bias, bias, 1], onAudioTracks)).toBe(true);
  expect.soft(hasQuad(palette.waveform, onAudioTracks)).toBe(true);
  expect(hasQuad(palette.midiNote, x => x < 0)).toBe(true);
});

it("keeps every later region body and its notes when an earlier MIDI region is dense", () => {
  // Zoomed out, the whole song is on screen: earlier dense MIDI regions used to spend the
  // entire quad buffer, so later regions lost their fill and showed only the HTML outline.
  const view = {
    startSample: 0, endSample: 480_000, widthPx: 960, heightPx: 410,
    trackCount: 4, laneHeightPx: 100, sampleRate: 48_000, tempoBpm: 120, dpr: 2,
  };
  const uploads: Float32Array[] = [];
  const gl = {
    createShader: () => ({}), shaderSource: vi.fn(), compileShader: vi.fn(), getShaderParameter: () => true,
    createProgram: () => ({}), attachShader: vi.fn(), linkProgram: vi.fn(), getProgramParameter: () => true, deleteShader: vi.fn(),
    createVertexArray: () => ({}), createBuffer: () => ({}), bindVertexArray: vi.fn(), bindBuffer: vi.fn(), bufferData: vi.fn(),
    getAttribLocation: () => 0, enableVertexAttribArray: vi.fn(), vertexAttribPointer: vi.fn(), useProgram: vi.fn(),
    bufferSubData: (_target: number, _offset: number, vertices: Float32Array, start: number, length: number) => {
      uploads.push(vertices.slice(start, start + length));
    },
    clearColor: vi.fn(), clear: vi.fn(), drawArrays: vi.fn(),
  };
  const renderer = new WebGL2Renderer(
    { getContext: () => gl } as unknown as HTMLCanvasElement,
    { getContext: () => ({ clearRect: vi.fn(), fillText: vi.fn(), fillRect: vi.fn() }) } as unknown as HTMLCanvasElement,
  );
  const track = (id: string, kind: TrackDetail["kind"], clips: ClipDetail[]): TrackDetail => ({
    track_id: id, name: id, kind, clips, gain_db: 0, pan: 0, mute: false, solo: false,
    effects: [], plugin_health: [], automation: [],
  });
  const midiClip = (id: string, start: number, noteCount: number, color: string): ClipDetail => ({
    clip_id: id, color, placement: { type: "absolute", start },
    extent: { type: "samples", len: 96_000 }, fades: { fade_in: null, fade_out: null }, gain_db: 0,
    content: { type: "midi", value: { local_start: 0, local_len: 3_840_000,
      notes: Array.from({ length: noteCount }, (_, i) => ({ start: (i * 191) % 3_800_000, len: 20_000, key: 48 + (i % 24), velocity: 90 })) } },
  });
  const dense = Array.from({ length: 4 }, (_, i) => midiClip(`dense-${i}`, i * 96_000, 20_000, "#ff0000"));
  const laterMidi = Array.from({ length: 4 }, (_, i) => midiClip(`later-${i}`, i * 96_000, 16, "#00ff00"));
  const audio: ClipDetail = {
    clip_id: "audio", color: "#0000ff", placement: { type: "absolute", start: 0 },
    extent: { type: "samples", len: 96_000 }, fades: { fade_in: null, fade_out: null }, gain_db: 0,
    content: { type: "audio", value: { media_id: "media", source_start: 0, source_len: 96_000, stretch: { type: "none" } } },
  };
  renderer.updatePeaks("audio", { mediaId: "media", startFrame: 0, endFrame: 96_000, bins: 1, data: new Float32Array([-0.5, 0.5]) });
  renderer.draw(view, [track("dense", "midi", dense), track("later", "midi", laterMidi), track("audio", "audio", [audio])],
    new Set(), new Map(), false, 0, 0);

  const palette = timelinePalette();
  const [scale, bias] = palette.clipTint;
  const vertices = uploads[0];
  const quadsOf = (color: number[], inRegion: (y: number) => boolean) => {
    let count = 0;
    for (let i = 0; i < vertices.length; i += 36) {
      if (inRegion(vertices[i + 1]) && color.every((c, j) => vertices[i + 2 + j] === Math.fround(c))) count++;
    }
    return count;
  };
  // Lanes start under the 48px ruler (96 device px at dpr 2) and are 100 device px tall.
  const rowOf = (index: number) => (y: number) => {
    const top = 1 - ((96 + index * 100) / view.heightPx) * 2;
    const bottom = 1 - ((96 + (index + 1) * 100) / view.heightPx) * 2;
    return y <= top && y > bottom;
  };
  const bodyQuads = 2 * Math.floor(CLIP_CORNER_RADIUS_PX * view.dpr) + 1;
  expect(vertices.length / 36).toBeLessThanOrEqual(16_384);
  expect(quadsOf([bias, scale + bias, bias, 1], () => true)).toBe(4 * bodyQuads);
  expect(quadsOf([bias, bias, scale + bias, 1], () => true)).toBe(bodyQuads);
  expect(quadsOf(palette.waveform, () => true)).toBeGreaterThan(0);
  expect(quadsOf(palette.midiNote, rowOf(1))).toBe(4 * 16);
});

it("projects the partial bar and 3/8 beats onto the same ruler coordinates", () => {
  const view = {
    startSample: 48_000, endSample: 144_000, widthPx: 192, heightPx: 400,
    trackCount: 1, laneHeightPx: 80, sampleRate: 48_000, tempoBpm: 120, dpr: 1,
    meterSegments: [{ id: "start", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } },
      { id: "three", start_beat: 2_880_000, time_signature: { numerator: 3, denominator: 8 } }],
  };
  const marks = timelineGridMarks(view);
  expect(marks.slice(0, 5).map(({ x, isBar }) => [x, isBar])).toEqual([[0, false], [48, true], [72, false], [96, false], [120, true]]);
  const fills = vi.fn();
  drawTimelineRuler({ fillText: vi.fn(), fillRect: fills } as unknown as CanvasRenderingContext2D, view);
  expect(fills.mock.calls.map(([x]) => x)).toContain(48);
  expect(timelineGridMarks({ ...view, widthPx: 128 }).filter(mark => !mark.isBar).map(mark => mark.x)).toEqual([0]);
});

it("accents 7/8 group boundaries without changing bar lines or numbered beats", () => {
  const view = {
    startSample: 0, endSample: 96_000, widthPx: 384, heightPx: 400,
    trackCount: 1, laneHeightPx: 80, sampleRate: 48_000, tempoBpm: 120, dpr: 1,
    meterSegments: [{ id: "start", start_beat: 0, time_signature: { numerator: 7, denominator: 8, beat_groups: [2, 2, 3] } }],
  };
  const marks = timelineGridMarks(view);
  expect(marks.filter(mark => mark.isBar).map(mark => [mark.x, mark.bar])).toEqual([[0, 1], [336, 2]]);
  expect(marks.filter(mark => mark.isGroup).map(mark => [mark.x, mark.beat])).toEqual([[96, 3], [192, 5]]);
  const fills = vi.fn();
  drawTimelineRuler({ fillText: vi.fn(), fillRect: fills } as unknown as CanvasRenderingContext2D, view);
  expect(fills.mock.calls.filter(([x, , , height]) => x === 96 && height === 3)).toHaveLength(1);
});

it("draws musical positions without tempo labels, even at a tempo change", () => {
  const labels = vi.fn<(label: string, x: number, y: number) => void>();
  const ctx = { fillText: labels, fillRect: vi.fn(), measureText: () => ({ width: 55 }) } as unknown as CanvasRenderingContext2D;
  drawTimelineRuler(ctx, {
    startSample: 0, endSample: 192_000, widthPx: 960, heightPx: 400,
    trackCount: 1, laneHeightPx: 80, sampleRate: 48_000, tempoBpm: 120, dpr: 1,
    tempoChanges: [{ id: "origin", start_sample: 0, start_beat: 0, bpm: 120, curve: "constant" }],
  });
  expect(labels.mock.calls.map(([label]) => label)).toContain("1");
  expect(labels.mock.calls.map(([label]) => label)).not.toContain("120.0 BPM");
});

it("thins ruler numbers by absolute bar index so scrolling never swaps odd and even bars", () => {
  const labelsAt = (startSample: number) => {
    const labels: string[] = [];
    const ctx = { fillText: (label: string) => labels.push(label), fillRect: vi.fn() } as unknown as CanvasRenderingContext2D;
    // 26px per bar (3692.3 samples/px): numbers must be thinned to every 2nd bar.
    drawTimelineRuler(ctx, {
      startSample, endSample: startSample + 96_000 / 26 * 400, widthPx: 400, heightPx: 400,
      trackCount: 1, laneHeightPx: 80, sampleRate: 48_000, tempoBpm: 120, dpr: 1,
    });
    return labels.map(Number);
  };
  for (const start of [0, 4_000, 100_000, 190_000, 300_000]) {
    const labels = labelsAt(start);
    expect(labels.length).toBeGreaterThan(3);
    expect(labels.every(bar => (bar - 1) % 2 === 0), `start=${start}: ${labels}`).toBe(true);
  }
});
