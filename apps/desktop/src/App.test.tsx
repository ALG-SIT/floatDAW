import { describe, expect, it } from "vitest";
import React from "react";
import { renderToString } from "react-dom/server";
import {
  addPreviewToCacheBudget,
  estimatePreviewCacheBytes,
  MAX_PARALLEL_PROPOSALS_PER_INTENT,
  MAX_PREVIEW_CACHE_BYTES,
  MAX_PREVIEW_CACHE_ENTRIES,
  makeSetEffectParamCommand,
  BUILTIN_EFFECT_CATALOG,
  makeInsertBuiltinEffectCommand,
  makeReplaceEffectChainCommand,
  makeAddMidiTrackWithSynthCommand,
  makeSynthPresetCommand,
  SYNTH_PRESETS,
  makeAddNoteCommand,
  makeDeleteNoteCommand,
  makeMoveNoteCommand,
  makeResizeNoteCommand,
  makeSetNoteVelocityCommand,
  makeQuantizeNotesCommand,
  makeTransposeNotesCommand,
  makeHumanizeNotesCommand,
  makeLegatoNotesCommand,
  metadataForEffect,
  PluginHealthIndicator,
  proposalBranchKey,
  selectParallelProposalDrafts,
} from "./App";
import type {
  ComparePreviewResult,
  Draft,
  EffectInstance,
  ParameterMetadata,
  PluginHealthView,
  TrackDetail,
} from "./types";

function draftFixture(
  draft_id: string,
  intent_ref: string | undefined,
  created_at_ms: number,
): Draft {
  return {
    draft_id,
    session_id: "session",
    label: `Proposal ${draft_id}`,
    base_revision: 0,
    destructive: false,
    diff: {
      changes: [],
      impact: { affected_entities: 1, destructive_effects: 0 },
    },
    created_at_ms,
    expires_at_ms: created_at_ms + 1_000,
    status: "pending",
    intent_ref,
  };
}

function previewFixture(samples: number): ComparePreviewResult {
  return {
    fidelity: { status: "full" },
    delta: {
      integrated_lufs: null,
      true_peak_dbtp: null,
      band_energy_db: null,
      centroid_hz: null,
    },
    base: {
      fidelity: { status: "full" },
      analysis: { loudness: null, spectrum: null },
      audio: Array.from({ length: samples }, () => 0),
    },
    proposed: {
      fidelity: { status: "full" },
      analysis: { loudness: null, spectrum: null },
      audio: Array.from({ length: samples }, () => 0),
    },
  };
}

function previewWithAudioLengths(baseLength: number, proposedLength: number): ComparePreviewResult {
  const preview = previewFixture(0);
  preview.base.audio = { length: baseLength } as unknown as number[];
  preview.proposed.audio = { length: proposedLength } as unknown as number[];
  return preview;
}

describe("PluginHealthIndicator", () => {
  it("renders correctly for available status without clamp", () => {
    const healthEntry: PluginHealthView = {
      instance_id: "test-id",
      status: "available",
      latency_clamped: false,
      raw_latency: 0,
    };
    const html = renderToString(<PluginHealthIndicator healthEntry={healthEntry} />);
    expect(html).toContain("plugin-health available");
    expect(html).not.toContain("clamped");
    expect(html).toContain("Available");
    expect(html).toContain("running");
  });

  it("renders warning and raw latency when latency is clamped", () => {
    const healthEntry: PluginHealthView = {
      instance_id: "test-id",
      status: "available",
      latency_clamped: true,
      raw_latency: 5000,
    };
    const html = renderToString(<PluginHealthIndicator healthEntry={healthEntry} />);
    expect(html).toContain("plugin-health available clamped");
    expect(html).toContain("Available");
    expect(html).toContain("running");
    expect(html).toContain("Warning: Reported latency 5000 samples / Compensation limit 4096 samples");
  });

  it("renders correct detail for other statuses", () => {
    const healthEntry: PluginHealthView = {
      instance_id: "test-id",
      status: "crashed",
      latency_clamped: false,
      raw_latency: 0,
    };
    const html = renderToString(<PluginHealthIndicator healthEntry={healthEntry} />);
    expect(html).toContain("plugin-health crashed");
    expect(html).toContain("Not responding");
    expect(html).toContain("crashed or hung");
  });
});

describe("parallel proposal selection", () => {
  it("keeps multiple pending alternatives for the same intent side by side", () => {
    const drafts = [
      draftFixture("draft-a", "intent-1", 1),
      draftFixture("draft-b", "intent-1", 2),
      draftFixture("draft-c", "intent-2", 3),
    ];

    const selected = selectParallelProposalDrafts(drafts);

    expect(selected.map((draft) => draft.draft_id)).toEqual([
      "draft-a",
      "draft-b",
      "draft-c",
    ]);
    expect(selected.filter((draft) => proposalBranchKey(draft) === "intent-1")).toHaveLength(2);
  });

  it("limits each intent branch to two or three visible alternatives", () => {
    const drafts = [
      draftFixture("draft-a", "intent-1", 1),
      draftFixture("draft-b", "intent-1", 2),
      draftFixture("draft-c", "intent-1", 3),
      draftFixture("draft-d", "intent-1", 4),
    ];

    const selected = selectParallelProposalDrafts(drafts);

    expect(selected.map((draft) => draft.draft_id)).toEqual([
      "draft-a",
      "draft-b",
      "draft-c",
    ]);
    expect(selected).toHaveLength(MAX_PARALLEL_PROPOSALS_PER_INTENT);
  });
});

describe("preview cache budget", () => {
  it("keeps only the three most recent preview alternatives", () => {
    let cache: Record<string, ComparePreviewResult> = {};
    for (const id of ["draft-a", "draft-b", "draft-c", "draft-d"]) {
      cache = addPreviewToCacheBudget(cache, id, previewFixture(2));
    }

    expect(Object.keys(cache)).toEqual(["draft-b", "draft-c", "draft-d"]);
    expect(Object.keys(cache)).toHaveLength(MAX_PREVIEW_CACHE_ENTRIES);
  });

  it("rejects a preview entry that would exceed the 512 MB budget", () => {
    const oversized = previewWithAudioLengths(
      MAX_PREVIEW_CACHE_BYTES / Float64Array.BYTES_PER_ELEMENT,
      1,
    );

    expect(estimatePreviewCacheBytes(oversized)).toBeGreaterThan(MAX_PREVIEW_CACHE_BYTES);
    expect(addPreviewToCacheBudget({}, "draft-huge", oversized)).toEqual({});
  });
});

describe("VST3 parameter editor helpers", () => {
  const effect: EffectInstance = {
    id: "00000000-0000-0000-0000-000000000001",
    plugin_id: { backend: "vst3", id: "mock.vst3.gain" },
    stable_slot_id: "slot-a",
    params: { "vst3:0": 0.25 },
    state_ref: { hash: "abc123" },
    latency_samples: 128,
    enabled: true,
  };

  it("maps instance-qualified VST3 metadata to effect-local parameter ids", () => {
    const metadata: ParameterMetadata[] = [
      {
        id: `${effect.id}:vst3:0`,
        name: "Gain",
        unit: "dB",
        minimum: -12,
        maximum: 12,
        description: "gain",
      },
      {
        id: "other:vst3:0",
        name: "Other",
        unit: "",
        minimum: 0,
        maximum: 1,
        description: "",
      },
    ];

    const parameters = metadataForEffect(effect, metadata);

    expect(parameters).toHaveLength(1);
    expect(parameters[0].paramId).toBe("vst3:0");
    expect(parameters[0].value).toBe(0.25);
    expect(parameters[0].metadata.name).toBe("Gain");
  });

  it("creates set_effect_param batches for the existing Core command", () => {
    expect(makeSetEffectParamCommand(effect, "vst3:0", 0.5)).toEqual({
      label: "Set mock.vst3.gain vst3:0",
      commands: [
        {
          kind: "set_effect_param",
          payload: {
            instance: effect.id,
            param_id: "vst3:0",
            value: 0.5,
          },
        },
      ],
    });
  });
});

describe("Float Synth command helpers", () => {
  const synth: EffectInstance = {
    id: "00000000-0000-0000-0000-000000000058",
    plugin_id: { backend: "built_in", id: "float.synth" },
    stable_slot_id: "synth-slot",
    params: {},
    state_ref: null,
    latency_samples: 0,
    enabled: true,
  };

  it("adds a MIDI track and its default synth in one undoable batch", () => {
    const batch = makeAddMidiTrackWithSynthCommand("track-58", "MIDI 1", synth.id);
    expect(batch.commands).toEqual([
      { kind: "add_track", payload: { id: "track-58", kind: "midi", name: "MIDI 1" } },
      { kind: "insert_effect", payload: { track: "track-58", instance: synth.id, plugin_id: "builtin:float.synth", at: 0 } },
    ]);
  });

  it("applies every factory preset parameter in one batch", () => {
    const batch = makeSynthPresetCommand(synth, SYNTH_PRESETS[0]);
    expect(batch.commands).toHaveLength(10);
    expect(batch.commands.every(command => command.kind === "set_effect_param")).toBe(true);
    const parameterIds = batch.commands.flatMap(command =>
      command.kind === "set_effect_param" ? [command.payload.param_id] : [],
    );
    expect(parameterIds).toContain("waveform");
    expect(parameterIds).toContain("gain_db");
  });
});

describe("built-in effect chain helpers", () => {
  const effects: EffectInstance[] = [
    { id: "eq-id", plugin_id: { backend: "built_in", id: "float.eq" }, stable_slot_id: "eq", params: {}, state_ref: null, latency_samples: 0, enabled: true },
    { id: "delay-id", plugin_id: { backend: "built_in", id: "float.delay" }, stable_slot_id: "delay", params: {}, state_ref: null, latency_samples: 0, enabled: true },
  ];
  const track = { track_id: "track-fx", effects } as TrackDetail;

  it("lists EQ, compressor, and all six new effects", () => {
    expect(BUILTIN_EFFECT_CATALOG.map(effect => effect.id)).toEqual([
      "float.eq", "float.comp", "float.delay", "float.reverb", "float.limiter", "float.saturator", "float.chorus", "float.gate",
    ]);
  });

  it("inserts and reorders effects through undoable Core commands", () => {
    expect(makeInsertBuiltinEffectCommand(track.track_id, "float.reverb", "reverb-id", 2).commands[0]).toEqual({
      kind: "insert_effect",
      payload: { track: "track-fx", instance: "reverb-id", plugin_id: "builtin:float.reverb", at: 2 },
    });
    expect(makeReplaceEffectChainCommand(track, [...effects].reverse(), "Move delay").commands[0]).toEqual({
      kind: "replace_plugin_chain",
      payload: { track: "track-fx", plugin_ids: ["builtin:float.delay", "builtin:float.eq"] },
    });
  });
});

describe("piano roll command helpers", () => {
  const note = { start: 0, len: 480_000, key: 60, velocity: 96 };
  const clip = "00000000-0000-0000-0000-000000000123";

  it("creates MIDI note edit batches for the shared CommandBus path", () => {
    expect(makeAddNoteCommand(clip, note).commands[0]).toEqual({
      kind: "add_notes",
      payload: { clip, notes: [note] },
    });
    expect(makeDeleteNoteCommand(clip, note).commands[0]).toEqual({
      kind: "delete_notes",
      payload: { clip, notes: [note] },
    });
    expect(makeMoveNoteCommand(clip, note, 240_000).commands[0]).toEqual({
      kind: "move_notes",
      payload: { clip, from: [note], start: 240_000 },
    });
    expect(makeResizeNoteCommand(clip, note, 960_000).commands[0]).toEqual({
      kind: "resize_notes",
      payload: { clip, from: [note], len: 960_000 },
    });
    expect(makeSetNoteVelocityCommand(clip, note, 80).commands[0]).toEqual({
      kind: "set_note_velocity",
      payload: { clip, from: [note], velocity: 80 },
    });
  });

  it("creates MIDI batch operations for the new commands", () => {
    const notes = [note];
    expect(makeQuantizeNotesCommand(clip, notes, 480_000, 1.0).commands[0]).toEqual({
      kind: "quantize_notes",
      payload: { clip_id: clip, note_ids: notes, grid: 480_000, strength: 1.0 },
    });
    expect(makeTransposeNotesCommand(clip, notes, 12).commands[0]).toEqual({
      kind: "transpose_notes",
      payload: { clip_id: clip, note_ids: notes, semitones: 12 },
    });
    expect(makeHumanizeNotesCommand(clip, notes, 10_000, 5, 42).commands[0]).toEqual({
      kind: "humanize_notes",
      payload: { clip_id: clip, note_ids: notes, timing_range: 10_000, velocity_range: 5, seed: 42 },
    });
    expect(makeLegatoNotesCommand(clip, notes).commands[0]).toEqual({
      kind: "legato_notes",
      payload: { clip_id: clip, note_ids: notes },
    });
  });
});
