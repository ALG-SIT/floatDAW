import { describe, expect, it } from "vitest";
import { createMidiJoinCommands, pasteStartSamples, samplesPerBeat, snapIntervalSamples, snapSample } from "./arrangementEditing";

describe("arrangement editing calculations", () => {
  it("uses the real project tempo", () => {
    expect(samplesPerBeat(48_000, 60)).toBe(48_000);
    expect(snapSample(70_000, snapIntervalSamples("beat", 100, 48_000, 60))).toBe(48_000);
  });

  it("selects finer auto snap units as beats become wider", () => {
    expect(snapIntervalSamples("auto", 50, 48_000, 120)).toBe(6_000);
    expect(snapIntervalSamples("auto", 500, 48_000, 120)).toBe(24_000);
    expect(snapIntervalSamples("auto", 2_000, 48_000, 120)).toBe(96_000);
  });

  it("aligns a copied group to the paste point without losing spacing", () => {
    expect(pasteStartSamples([4_000, 10_000, 16_000], 48_000)).toEqual([48_000, 54_000, 60_000]);
  });

  it("calculates snap intervals for all sub-divisions and triplets", () => {
    const beat = samplesPerBeat(48_000, 60);
    expect(snapIntervalSamples("1/2", 100, 48_000, 60)).toBe(beat * 2);
    expect(snapIntervalSamples("1/4", 100, 48_000, 60)).toBe(beat);
    expect(snapIntervalSamples("1/8", 100, 48_000, 60)).toBe(beat / 2);
    expect(snapIntervalSamples("1/16", 100, 48_000, 60)).toBe(beat / 4);
    expect(snapIntervalSamples("1/32", 100, 48_000, 60)).toBe(beat / 8);
    expect(snapIntervalSamples("1/2t", 100, 48_000, 60)).toBe((beat * 4) / 3);
    expect(snapIntervalSamples("1/4t", 100, 48_000, 60)).toBe((beat * 2) / 3);
    expect(snapIntervalSamples("1/8t", 100, 48_000, 60)).toBe(beat / 3);
    expect(snapIntervalSamples("1/16t", 100, 48_000, 60)).toBe(beat / 6);
  });
});
import { createCrossfadeCommands, placementAt, projectEndSample, resolveOverlaps } from "./arrangementEditing";
import type { Viewport } from "./renderer";
import { TICKS_PER_QUARTER } from "./renderer";
import type { TrackDetail, ClipDetail } from "./types";

/** 48 kHz / 120 BPM: one beat is 24 000 samples and TICKS_PER_QUARTER ticks. */
const vp: Viewport = {
  startSample: 0,
  endSample: 48_000,
  widthPx: 100,
  heightPx: 100,
  trackCount: 1,
  laneHeightPx: 96,
  sampleRate: 48_000,
  tempoBpm: 120,
  dpr: 1,
};

describe("MIDI region join", () => {
  it.each([
    ["notes append", 150_000, 0],
    ["event append", 0, 150_000],
    ["combined origin maximum", 75_000, 75_000],
  ])("joins large MIDI payloads: %s", (_label, noteCount, eventCount) => {
    const notes = Array.from({ length: noteCount }, (_, i) => ({ start: i % 100, len: 1, key: 60, velocity: 90 }));
    const events = Array.from({ length: eventCount }, (_, i) => ({ at: i % 100, kind: { kind: "program_change" as const, program: i % 128 } }));
    const clip = (id: string, start: number, filled: boolean): ClipDetail => ({
      clip_id: id, placement: { type: "musical", start }, extent: { type: "musical", len: 100 },
      content: { type: "midi", value: { local_start: 20, local_len: 100, notes: filled ? notes : [], events: filled ? events : [] } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    });
    const track: TrackDetail = { track_id: "t", kind: "midi", name: "T", gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [clip("a", 0, true), clip("b", 100, false)] };
    const before = JSON.stringify(track);
    const selected = track.clips.map(clip => ({ track, trackIndex: 0, clip })).reverse();
    let ids = 0;
    const result = createMidiJoinCommands(selected, vp, () => { ids++; return "joined"; });
    expect(result).toEqual([
      { kind: "delete_clip", payload: { clip: "a" } },
      { kind: "delete_clip", payload: { clip: "b" } },
      { kind: "add_clip", payload: { track: "t", clip: "joined", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 200 }, content: { type: "midi", value: { notes, events, local_start: 20, local_len: 200 } } } },
    ]);
    expect(ids).toBe(1);
    expect(JSON.stringify(track)).toBe(before);
    expect(selected.map(item => item.clip.clip_id)).toEqual(["b", "a"]);
  }, 30_000);

  it("joins a large group in original track order without mutating input", () => {
    const count = 2048;
    const clips: ClipDetail[] = Array.from({ length: count }, (_, i) => ({
      clip_id: `group-${i}`, placement: { type: "musical", start: i }, extent: { type: "musical", len: 1 },
      content: { type: "midi", value: { notes: [], events: [], local_start: 0, local_len: 1 } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    }));
    const track: TrackDetail = { track_id: "group", kind: "midi", name: "G", gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips };
    const before = JSON.stringify(track);
    const selected = clips.map(clip => ({ track, trackIndex: 0, clip })).reverse();
    const result = createMidiJoinCommands(selected, vp, () => "joined");
    expect(result).toEqual([
      ...clips.map(clip => ({ kind: "delete_clip", payload: { clip: clip.clip_id } })),
      { kind: "add_clip", payload: { track: "group", clip: "joined", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: count }, content: { type: "midi", value: { notes: [], events: [], local_start: 0, local_len: count } } } },
    ]);
    expect(JSON.stringify(track)).toBe(before);
    expect(selected.map(item => item.clip.clip_id)).toEqual(clips.map(clip => clip.clip_id).reverse());
  });
  it("keeps track event order with bounded clip-array reads for a large reversed selection", () => {
    const count = 256;
    const clips: ClipDetail[] = Array.from({ length: count }, (_, i) => ({
      clip_id: `clip-${i}`, placement: { type: "musical", start: count - 1 - i },
      extent: { type: "musical", len: 100 },
      content: { type: "midi", value: { local_start: 20, local_len: 100,
        notes: [{ start: 0, len: 10, key: 60, velocity: 90 }],
        events: [{ at: 420 - (count - 1 - i), kind: { kind: "program_change", program: i % 128 } }] } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    }));
    const original = structuredClone(clips);
    let reads = 0;
    const counted = new Proxy(clips, { get(target, key, receiver) {
      if (typeof key === "string" && /^(0|[1-9]\d*)$/.test(key)) reads++;
      return Reflect.get(target, key, receiver);
    } });
    const track: TrackDetail = { track_id: "t", kind: "midi", name: "T", gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: counted };
    const selected = clips.map(clip => ({ track, trackIndex: 0, clip })).reverse();
    let ids = 0;
    const commands = createMidiJoinCommands(selected, vp, () => { ids++; return "joined"; });
    expect(commands).toEqual([
      ...clips.map(clip => ({ kind: "delete_clip", payload: { clip: clip.clip_id } })),
      { kind: "add_clip", payload: { track: "t", clip: "joined", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 355 }, content: { type: "midi", value: {
        notes: clips.map((_, i) => ({ start: count - 1 - i, len: 10, key: 60, velocity: 90 })),
        events: clips.map((_, i) => ({ at: 420, kind: { kind: "program_change", program: i % 128 } })),
        local_start: 20, local_len: 355,
      } } } },
    ]);
    expect(ids).toBe(1);
    expect(clips).toEqual(original);
    // One conservative-order scan plus at most one indexing pass.
    expect(reads).toBeLessThanOrEqual(count * 2);
  });
  it("does not reorder tied notes across an unselected clip", () => {
    const clip = (id: string, velocities: number[]): ClipDetail => ({
      clip_id: id, placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 100 },
      content: { type: "midi", value: { local_start: 0, local_len: 100, notes: velocities.map(velocity => ({ start: 0, len: 10, key: 60, velocity })), events: [] } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    });
    const track: TrackDetail = { track_id: "t", kind: "midi", name: "T", gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [clip("a", [10]), clip("c", Array(16).fill(100)), clip("b", [])] };
    const selected = [track.clips[0], track.clips[2]].map(clip => ({ track, trackIndex: 0, clip }));
    const result = createMidiJoinCommands(selected, vp, () => "joined");
    // A rejection is safe; if commands are emitted, the stable tie order must remain.
    if (result) {
      const add = result.find(command => command.kind === "add_clip");
      expect(add?.kind).toBe("add_clip");
      if (add?.kind !== "add_clip" || add.payload.content.type !== "midi") throw new Error("missing MIDI add");
      const c = track.clips[1].content;
      if (c.type !== "midi") throw new Error("expected MIDI");
      expect([...c.value.notes, ...add.payload.content.value.notes].map(note => note.velocity)).toEqual([10, ...Array(16).fill(100)]);
    }
  });
  it("allows safe note traversal and protects hidden or offset overlapping notes", () => {
    const clip = (id: string, placement: number, local: number, start: number, len: number, key = 60): ClipDetail => ({
      clip_id: id, placement: { type: "musical", start: placement }, extent: { type: "musical", len: 10 },
      content: { type: "midi", value: { local_start: local, local_len: 10, notes: [{ start, len, key, velocity: 90 }], events: [] } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    });
    const a = clip("a", 100, 20, 30, 10); // absolute 110..120, outside visible extent
    const b = clip("b", 300, 0, 0, 10);
    const track: TrackDetail = { track_id: "t", kind: "midi", name: "T", gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] };
    const join = (middle: ClipDetail) => {
      track.clips = [a, middle, b];
      return createMidiJoinCommands([b, a].map(clip => ({ track, trackIndex: 0, clip })), vp, () => "joined");
    };
    expect(join(clip("c", 110, 0, 0, 10))).toBeNull();
    expect(join(clip("c", 120, 0, 0, 10))).not.toBeNull();
    expect(join(clip("c", 110, 0, 0, 10, 61))).not.toBeNull();
    const c = clip("c", 110, 0, 0, 10);
    track.clips = [c, a, b];
    expect(createMidiJoinCommands([b, a].map(clip => ({ track, trackIndex: 0, clip })), vp, () => "joined")).not.toBeNull();
    track.clips = [a, { ...a, clip_id: "b" }];
    const result = createMidiJoinCommands([...track.clips].reverse().map(clip => ({ track, trackIndex: 0, clip })), vp, () => "joined");
    expect(result?.find(command => command.kind === "add_clip")).toMatchObject({ payload: { content: { value: { notes: [{ start: 10 }, { start: 10 }] } } } });
  });
  it("rejects a join that would move a program change after an unselected clip", () => {
    const clip = (id: string, program?: number): ClipDetail => ({
      clip_id: id, placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 100 },
      content: { type: "midi", value: { local_start: 0, local_len: 100, notes: [], events: program === undefined ? [] : [{ at: 0, kind: { kind: "program_change", program } }] } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    });
    const track: TrackDetail = { track_id: "t", kind: "midi", name: "T", gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [clip("a", 1), clip("c", 2), clip("b")] };
    // Engine traverses track.clips and stable-sorts events by sample; AddClip
    // appends. Deleting A/B then adding would change program order [1, 2] to [2, 1].
    const selected = [track.clips[0], track.clips[2]].map(clip => ({ track, trackIndex: 0, clip }));
    expect(createMidiJoinCommands(selected, vp, () => "joined")).toBeNull();
    const other: TrackDetail = { ...track, track_id: "other", clips: [clip("x"), clip("y")] };
    expect(createMidiJoinCommands([...other.clips.map(clip => ({ track: other, trackIndex: 1, clip })), ...selected], vp, () => "joined")).toBeNull();
    // An unselected event preceding the selected events retains its order.
    track.clips = [track.clips[1], track.clips[0], track.clips[2]];
    expect(createMidiJoinCommands(selected, vp, () => "joined")).not.toBeNull();
  });
  it("preserves compiled notes and events outside a visible region", () => {
    const clip: ClipDetail = {
      clip_id: "a", placement: { type: "musical", start: 100 }, extent: { type: "musical", len: 100 },
      content: { type: "midi", value: { local_start: 20, local_len: 100,
        notes: [{ start: 10, len: 30, key: 60, velocity: 90 }, { start: 110, len: 30, key: 61, velocity: 90 }, { start: 130, len: 10, key: 62, velocity: 90 }],
        events: [10, 20, 119, 120].map(at => ({ at, kind: { kind: "pitch_bend" as const, value: 100 } })) } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    };
    const track: TrackDetail = { track_id: "t", kind: "midi", name: "T", gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [clip, { ...clip, clip_id: "b", placement: { type: "musical", start: 300 }, content: { type: "midi", value: { local_start: 0, local_len: 100, notes: [], events: [] } } }] };
    const commands = createMidiJoinCommands(track.clips.map(clip => ({ track, trackIndex: 0, clip })), vp, () => "joined");
    expect(commands?.at(-1)).toMatchObject({ payload: { content: { value: {
      local_start: 10,
      notes: [{ start: 0, len: 30, key: 60 }, { start: 100, len: 30, key: 61 }, { start: 120, len: 10, key: 62 }],
      events: [{ at: 0 }, { at: 10 }, { at: 109 }, { at: 110 }],
    } } } });
  });
  it("inherits the earliest selected region color regardless of selection order", () => {
    const clip = (id: string, start: number, color: string): ClipDetail => ({
      clip_id: id, placement: { type: "musical", start }, extent: { type: "musical", len: 100 },
      content: { type: "midi", value: { notes: [], events: [], local_start: 0, local_len: 100 } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0, color,
    });
    const track: TrackDetail = { track_id: "t", kind: "midi", name: "T", gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [clip("late", 200, "#ff0000"), clip("early", 0, "#0000ff")] };
    const result = createMidiJoinCommands(track.clips.map(clip => ({ track, trackIndex: 0, clip })), vp, () => "joined");
    expect(result).toContainEqual({ kind: "set_clip_color", payload: { clip_id: "joined", color: "#0000ff" } });
  });
  it("keeps note and controller positions across gaps and tracks in one batch", () => {
    const clip = (id: string, start: number): ClipDetail => ({
      clip_id: id, placement: { type: "musical", start }, extent: { type: "musical", len: 100 },
      content: { type: "midi", value: { local_start: 20, local_len: 100,
        notes: [{ start: 30, len: 10, key: 60, velocity: 90 }],
        events: [{ at: 40, kind: { kind: "pitch_bend", value: 100 } }, { at: 50, kind: { kind: "control_change", controller: 1, value: 3 } }] } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    });
    const track = (id: string, clips: ClipDetail[]): TrackDetail => ({ track_id: id, kind: "midi", name: id, gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips });
    const a = track("a", [clip("a1", 100), clip("a2", 300)]);
    const b = track("b", [clip("b1", 0), clip("b2", 100)]);
    const result = createMidiJoinCommands([a, b].flatMap((track, trackIndex) => track.clips.map(clip => ({ track, trackIndex, clip }))), vp, () => "new");
    expect(result).not.toBeNull();
    expect(result!.filter(command => command.kind === "delete_clip")).toHaveLength(4);
    const adds = result!.filter(command => command.kind === "add_clip");
    expect(adds).toHaveLength(2);
    expect(adds[0]).toMatchObject({ payload: { placement: { type: "musical", start: 100 }, extent: { type: "musical", len: 300 }, content: { value: { notes: [{ start: 10 }, { start: 210 }], events: [{ at: 20 }, { at: 30 }, { at: 220 }, { at: 230 }] } } } });
    expect(createMidiJoinCommands([{ track: a, trackIndex: 0, clip: a.clips[0] }], vp)).toBeNull();
    expect(createMidiJoinCommands(a.clips.map(clip => ({ track: a, trackIndex: 0, clip: { ...clip, muted: true } })), vp)).toBeNull();
    expect(createMidiJoinCommands(a.clips.map(clip => ({ track: a, trackIndex: 0, clip: { ...clip, placement: { type: "absolute", start: 0 } } })), vp)).toBeNull();
  });
});

describe("resolveOverlaps", () => {
  it("does not treat exactly adjacent clips as overlapping", () => {
    const left: ClipDetail = {
      clip_id: "left", placement: { type: "absolute", start: 0 },
      extent: { type: "samples", len: 1000 },
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 1000, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null }, gain_db: 0,
    };
    const right = { ...left, clip_id: "right", placement: { type: "absolute" as const, start: 1000 } };
    const track: TrackDetail = {
      track_id: "t", kind: "audio", name: "T", gain_db: 0, pan: 0, mute: false, solo: false,
      effects: [], plugin_health: [], automation: [], clips: [left, right],
    };

    expect(resolveOverlaps([track], [left], vp)).toEqual([]);
    expect(resolveOverlaps([track], [right], vp)).toEqual([]);
  });

  it("resolves overlap cases correctly", () => {
    const existingClip: ClipDetail = {
      clip_id: "clip-existing",
      placement: { type: "absolute", start: 1000 },
      extent: { type: "samples", len: 1000 },
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 1000, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    };

    // 1. 完全被覆
    const activeCover: ClipDetail = {
      clip_id: "clip-active",
      placement: { type: "absolute", start: 800 },
      extent: { type: "samples", len: 1400 },
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 1400, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    };
    const track1: TrackDetail = {
      track_id: "t1",
      kind: "audio",
      name: "T1",
      gain_db: 0,
      pan: 0,
      mute: false,
      solo: false,
      effects: [],
      plugin_health: [],
      automation: [],
      clips: [existingClip, activeCover],
    };
    const cmds1 = resolveOverlaps([track1], [activeCover], vp);
    expect(cmds1).toEqual([
      { kind: "delete_clip", payload: { clip: "clip-existing" } },
    ]);

    // 2. 左側重なり
    const activeLeft: ClipDetail = {
      clip_id: "clip-active",
      placement: { type: "absolute", start: 1800 },
      extent: { type: "samples", len: 700 },
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 700, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    };
    const track2 = { ...track1, clips: [existingClip, activeLeft] };
    const cmds2 = resolveOverlaps([track2], [activeLeft], vp);
    expect(cmds2).toEqual([
      {
        kind: "trim_clip",
        payload: { clip: "clip-existing", edge: "end", new_length: { type: "samples", value: 800 } },
      },
    ]);

    // 3. 右側重なり
    const activeRight: ClipDetail = {
      clip_id: "clip-active",
      placement: { type: "absolute", start: 500 },
      extent: { type: "samples", len: 700 },
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 700, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    };
    const track3 = { ...track1, clips: [existingClip, activeRight] };
    const cmds3 = resolveOverlaps([track3], [activeRight], vp);
    expect(cmds3).toEqual([
      {
        kind: "trim_clip",
        payload: { clip: "clip-existing", edge: "start", new_length: { type: "samples", value: 800 } },
      },
    ]);

    // 4. 中抜き
    const activeInner: ClipDetail = {
      clip_id: "clip-active",
      placement: { type: "absolute", start: 1400 },
      extent: { type: "samples", len: 200 },
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 200, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    };
    const track4 = { ...track1, clips: [existingClip, activeInner] };
    const cmds4 = resolveOverlaps([track4], [activeInner], vp);
    expect(cmds4.length).toBe(2);
    expect(cmds4[0].kind).toBe("split_clip");
    expect((cmds4[0].payload as any).clip).toBe("clip-existing");
    expect((cmds4[0].payload as any).at).toEqual({ type: "samples", value: 400 });
    const rightId = (cmds4[0].payload as any).right_clip;
    expect(cmds4[1]).toEqual({
      kind: "trim_clip",
      payload: { clip: rightId, edge: "start", new_length: { type: "samples", value: 400 } },
    });
  });
});


describe("createCrossfadeCommands", () => {
  it("creates crossfade commands with overlap width", () => {
    const left: ClipDetail = {
      clip_id: "left",
      placement: { type: "absolute", start: 1000 },
      extent: { type: "samples", len: 1000 }, // 1000 ~ 2000
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 1000, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    };
    const right: ClipDetail = {
      clip_id: "right",
      placement: { type: "absolute", start: 1800 },
      extent: { type: "samples", len: 1000 }, // 1800 ~ 2800
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 1000, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    };
    const cmds = createCrossfadeCommands(left, right, 48000, vp);
    expect(cmds).toEqual([
      {
        kind: "set_fade",
        payload: {
          clip: "left",
          edge: "end",
          fade: { len: { type: "samples", value: 200 }, curve: "equal_power" },
        },
      },
      {
        kind: "set_fade",
        payload: {
          clip: "right",
          edge: "start",
          fade: { len: { type: "samples", value: 200 }, curve: "equal_power" },
        },
      },
    ]);
  });

  it("creates crossfade commands with default 10ms width when no overlap", () => {
    const left: ClipDetail = {
      clip_id: "left",
      placement: { type: "absolute", start: 1000 },
      extent: { type: "samples", len: 1000 }, // 1000 ~ 2000
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 1000, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    };
    const right: ClipDetail = {
      clip_id: "right",
      placement: { type: "absolute", start: 2000 },
      extent: { type: "samples", len: 1000 }, // 2000 ~ 3000
      content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 1000, stretch: { type: "none" } } },
      fades: { fade_in: null, fade_out: null },
      gain_db: 0,
    };
    // 48000Hz * 10ms = 480 samples
    const cmds = createCrossfadeCommands(left, right, 48000, vp);
    expect(cmds).toEqual([
      {
        kind: "set_fade",
        payload: {
          clip: "left",
          edge: "end",
          fade: { len: { type: "samples", value: 480 }, curve: "equal_power" },
        },
      },
      {
        kind: "set_fade",
        payload: {
          clip: "right",
          edge: "start",
          fade: { len: { type: "samples", value: 480 }, curve: "equal_power" },
        },
      },
    ]);
  });
});

describe("musical clip timebase", () => {
  const midiClip: ClipDetail = {
    clip_id: "midi",
    // 4 bars at 120 BPM = 16 beats. Musical placement and extent are canonical
    // ticks (TICKS_PER_QUARTER per beat), not samples.
    placement: { type: "musical", start: 0 },
    extent: { type: "musical", len: 16 * TICKS_PER_QUARTER },
    content: { type: "midi", value: { notes: [], events: [], local_start: 0, local_len: 16 * TICKS_PER_QUARTER } },
    fades: { fade_in: null, fade_out: null },
    gain_db: 0,
  };
  const audioClip: ClipDetail = {
    clip_id: "audio",
    placement: { type: "absolute", start: 0 },
    extent: { type: "samples", len: 144_000 },
    content: { type: "audio", value: { media_id: "m", source_start: 0, source_len: 144_000, stretch: { type: "none" } } },
    fades: { fade_in: null, fade_out: null },
    gain_db: 0,
  };

  it("measures a musical clip on the timeline in samples, not ticks", () => {
    // 16 beats at 120 BPM = 8 s = 384 000 samples.
    const track: TrackDetail = {
      track_id: "t", kind: "midi", name: "Keys", gain_db: 0, pan: 0, mute: false, solo: false,
      effects: [], plugin_health: [], automation: [], clips: [midiClip],
    };
    expect(projectEndSample([track], vp)).toBe(384_000);
  });

  it("writes a dragged musical clip back as ticks", () => {
    // Dropping the clip at timeline sample 96 000 (= beat 4) must store 4 beats
    // of ticks, never the sample count.
    expect(placementAt(96_000, midiClip, vp)).toEqual({
      type: "musical",
      start: 4 * TICKS_PER_QUARTER,
    });
    expect(placementAt(96_000, audioClip, vp)).toEqual({ type: "absolute", start: 96_000 });
  });

  it("trims an overlapped musical clip using a musical length", () => {
    // Active audio clip covers samples 192 000.. so the MIDI clip must be
    // trimmed to 4 beats, expressed in ticks.
    const active: ClipDetail = {
      ...audioClip,
      clip_id: "active",
      placement: { type: "absolute", start: 96_000 },
      extent: { type: "samples", len: 288_000 },
    };
    const track: TrackDetail = {
      track_id: "t", kind: "midi", name: "Keys", gain_db: 0, pan: 0, mute: false, solo: false,
      effects: [], plugin_health: [], automation: [], clips: [midiClip, active],
    };
    expect(resolveOverlaps([track], [active], vp)).toEqual([
      {
        kind: "trim_clip",
        payload: {
          clip: "midi",
          edge: "end",
          new_length: { type: "musical", value: 4 * TICKS_PER_QUARTER },
        },
      },
    ]);
  });

  it("expresses each crossfade side in its own clip's extent domain", () => {
    // MIDI clip spans 0..384 000 samples; the audio clip starts at 336 000, so
    // the overlap is 48 000 samples (= 2 beats). float-core rejects a fade whose
    // DurationValue domain differs from the clip extent, so the musical clip
    // must get musical ticks and the sample clip must get samples.
    const right: ClipDetail = { ...audioClip, placement: { type: "absolute", start: 336_000 } };
    const commands = createCrossfadeCommands(midiClip, right, 48_000, vp);
    expect(commands).toHaveLength(2);
    expect(commands[0]).toMatchObject({
      kind: "set_fade",
      payload: {
        clip: "midi",
        edge: "end",
        fade: { len: { type: "musical", value: 2 * TICKS_PER_QUARTER } },
      },
    });
    expect(commands[1]).toMatchObject({
      kind: "set_fade",
      payload: {
        clip: "audio",
        edge: "start",
        fade: { len: { type: "samples", value: 48_000 } },
      },
    });
  });

  it("anchors a trimmed musical length on the clip's exact tick, not a rounded sample", () => {
    // A start tick that does not land on a whole sample: 1 sample is 40 ticks at
    // 120 BPM / 48 kHz, so a round-tripped anchor would drift the trimmed end.
    const offset: ClipDetail = {
      ...midiClip,
      clip_id: "offset",
      placement: { type: "musical", start: TICKS_PER_QUARTER + 17 },
      extent: { type: "musical", len: 8 * TICKS_PER_QUARTER },
    };
    const active: ClipDetail = {
      ...audioClip,
      clip_id: "active",
      placement: { type: "absolute", start: 120_000 },
      extent: { type: "samples", len: 240_000 },
    };
    const track: TrackDetail = {
      track_id: "t", kind: "midi", name: "Keys", gain_db: 0, pan: 0, mute: false, solo: false,
      effects: [], plugin_health: [], automation: [], clips: [offset, active],
    };
    const commands = resolveOverlaps([track], [active], vp);
    expect(commands).toHaveLength(1);
    const trim = commands[0] as { payload: { new_length: { type: string; value: number } } };
    expect(trim.payload.new_length.type).toBe("musical");
    // Clip starts at tick TICKS_PER_QUARTER + 17 and must end exactly where the
    // active clip starts (sample 120 000 = tick 5 * TICKS_PER_QUARTER).
    expect(trim.payload.new_length.value).toBe(4 * TICKS_PER_QUARTER - 17);
  });

  it("converts across a tempo change instead of assuming one constant tempo", () => {
    // 120 BPM until sample 96 000 (beat 4), then 60 BPM: one beat becomes 48 000
    // samples, so beat 6 sits at 96 000 + 2 * 48 000 = 192 000.
    const mapped: Viewport = {
      ...vp,
      tempoChanges: [
        { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" },
        {
          id: "slow",
          start_beat: 4 * TICKS_PER_QUARTER,
          start_sample: 96_000,
          bpm: 60,
          curve: "constant",
        },
      ],
    };
    const clip: ClipDetail = {
      ...midiClip,
      placement: { type: "musical", start: 4 * TICKS_PER_QUARTER },
      extent: { type: "musical", len: 2 * TICKS_PER_QUARTER },
    };
    const track: TrackDetail = {
      track_id: "t", kind: "midi", name: "Keys", gain_db: 0, pan: 0, mute: false, solo: false,
      effects: [], plugin_health: [], automation: [], clips: [clip],
    };
    expect(projectEndSample([track], mapped)).toBe(192_000);
    expect(placementAt(192_000, clip, mapped)).toEqual({
      type: "musical",
      start: 6 * TICKS_PER_QUARTER,
    });
  });

  it("handles an absolute placement that carries a musical extent", () => {
    const hybrid: ClipDetail = {
      ...audioClip,
      clip_id: "hybrid",
      placement: { type: "absolute", start: 24_000 },
      extent: { type: "musical", len: 4 * TICKS_PER_QUARTER },
    };
    const track: TrackDetail = {
      track_id: "t", kind: "audio", name: "A", gain_db: 0, pan: 0, mute: false, solo: false,
      effects: [], plugin_health: [], automation: [], clips: [hybrid],
    };
    // Starts at beat 1 and lasts 4 beats, so it ends at beat 5 = 120 000 samples.
    expect(projectEndSample([track], vp)).toBe(120_000);
    expect(placementAt(48_000, hybrid, vp)).toEqual({ type: "absolute", start: 48_000 });
  });
});
