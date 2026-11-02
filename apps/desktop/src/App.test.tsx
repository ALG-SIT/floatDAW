import { describe, expect, it, vi } from "vitest";
import React from "react";
import { renderToString } from "react-dom/server";
import { dictionaryFor, formatMessage } from "./i18n";
import type { AiRouteSummary } from "./App";
import { ResyncCoordinator } from "./resync";
import {
  addPreviewToCacheBudget,
  decodePreviewPcm,
  estimatePreviewCacheBytes,
  MAX_PARALLEL_PROPOSALS_PER_INTENT,
  MAX_PREVIEW_CACHE_BYTES,
  MAX_PREVIEW_CACHE_ENTRIES,
  makeSetEffectParamCommand,
  BUILTIN_EFFECT_CATALOG,
  makeInsertBuiltinEffectCommand,
  makeInsertPluginCommand,
  makeInsertOrReplaceInstrumentCommand,
  makeRemoveEffectsCommand,
  makeReorderEffectChainCommand,
  isDestructiveBatch,
  isInstrumentEffect,
  isEffectRoleKnown,
  DESTRUCTIVE_COMMAND_KINDS,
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
  calculateBrowserWidth,
  calculateContextWidth,
  calculateGridColumns,
  AiRequestGate,
  resolveAiScope,
  planDependencies,
  updatePlanSelection,
  canUseAdjustRouting,
  buildHttpMcpDescriptor,
  buildStdioMcpConfig,
  primaryShortcutLabel,
  isPrimaryShortcut,
  localizedRouterFallback,
} from "./App";
import type {
  Batch,
  ComparePreviewResult,
  Draft,
  EffectInstance,
  ParameterMetadata,
  PluginCatalogEntry,
  PluginHealthView,
  TrackDetail,
} from "./types";

describe("localized Partner router fallback", () => {
  const route: AiRouteSummary = {
    mode: "ask_clarifying_question",
    project_summary: false,
    selection_detail: false,
    timeline_structure: false,
    plugin_catalog: false,
    action_catalog: false,
    command_schema: false,
    source: "fallback",
    plan_required: false,
    audio_analysis: false,
    draft_only: false,
    response_language: "en",
    remember_preference: false,
    requires_new_track: false,
    requires_new_clip: false,
    plan_kind: "mix",
    reason: "clarification_router_context_limit",
    confidence: null,
  };
  const ja = dictionaryFor("ja");
  const translate = (key: keyof typeof ja) => ja[key];

  it("uses the Japanese UI locale for fallback replies even when routing defaults to English", () => {
    expect(localizedRouterFallback(route, translate)).toBe(ja["partner.fallbackContextLimit"]);
    expect(localizedRouterFallback({ ...route, reason: "clarification_missing_user_message" }, translate))
      .toBe(ja["partner.fallbackMissingRequest"]);
    expect(localizedRouterFallback({ ...route, reason: "clarification_router_unavailable" }, translate))
      .toBe(ja["partner.fallbackRouterUnavailable"]);
    expect(localizedRouterFallback({ ...route, reason: "clarification_router_timeout" }, translate))
      .toBe(ja["partner.fallbackRouterUnavailable"]);
    expect(localizedRouterFallback({ ...route, reason: "fallback_project_context" }, translate)).toBeNull();
    expect(localizedRouterFallback({ ...route, reason: "legacy_unknown_fallback" }, translate)).toBeNull();
    expect(localizedRouterFallback({ ...route, source: "llm" }, translate)).toBeNull();
  });
});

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
    execution_status: "preview_available",
    plan: [],
    scope_summary: "project",
    strength: 1,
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
      range: { start_sample: 0, end_sample: Math.max(1, samples / 2) },
      fidelity: { status: "full" },
      analysis: { loudness: null, spectrum: null },
      audio: Array.from({ length: samples }, () => 0),
    },
    proposed: {
      range: { start_sample: 0, end_sample: Math.max(1, samples / 2) },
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
  it("shows a sanitized failure code on an unavailable instance", () => {
    const html = renderToString(<PluginHealthIndicator healthEntry={{ instance_id: "test-id", status: "unavailable", reason: "plugin_state_load_failed" }} />);
    expect(html).toContain("plugin_state_load_failed");
  });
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

describe("AI request and MCP client helpers", () => {
  it("uses whole-project scope unless a concrete selection scope is requested", () => {
    expect(resolveAiScope("project", { trackId: "track-1", clipId: "clip-1" })).toEqual({
      trackId: null,
      clipId: null,
    });
    expect(resolveAiScope("selection", { trackId: "track-1", clipId: "clip-1" })).toEqual({
      trackId: "track-1",
      clipId: "clip-1",
    });
    expect(resolveAiScope("selection", {})).toEqual({ trackId: null, clipId: null });
  });

  it("shows and enforces dependencies when selecting plan commands", () => {
    const plan = [
      { command_index: 0, action_id: "add_track", label: "Add track", enabled: true },
      { command_index: 1, action_id: "add_clip", label: "Add clip", enabled: true, requires_command_indices: [0] },
      { command_index: 2, action_id: "add_notes", label: "Add notes", enabled: true, requires_command_indices: [0, 1] },
    ];
    expect(planDependencies(plan).get(2)).toEqual([0, 1]);
    expect(updatePlanSelection(plan, [], 2, true)).toEqual([0, 1, 2]);
    expect(updatePlanSelection(plan, [0, 1, 2], 0, false)).toEqual([]);
  });

  it("offers Adjust only when every planned operation is parameter-only", () => {
    const parameterPlan = [
      { command_index: 0, action_id: "set_track_param", label: "Change gain", enabled: true },
    ];
    const structuralPlan = [
      ...parameterPlan,
      { command_index: 1, action_id: "add_clip", label: "Add clip", enabled: true, requires_command_indices: [0] },
    ];
    expect(canUseAdjustRouting(parameterPlan)).toBe(true);
    expect(canUseAdjustRouting(structuralPlan)).toBe(false);
    expect(canUseAdjustRouting([])).toBe(false);
  });

  it("allows one active AI request and rejects late results after cancellation", () => {
    const gate = new AiRequestGate();
    expect(gate.tryStart("request-a")).toBe(true);
    expect(gate.tryStart("request-b")).toBe(false);
    expect(gate.cancel()).toBe("request-a");
    expect(gate.isCurrent("request-a")).toBe(false);
    expect(gate.tryStart("request-b")).toBe(true);
    expect(gate.finish("request-a")).toBe(false);
    expect(gate.finish("request-b")).toBe(true);
  });

  it("builds copyable HTTP and stdio client configuration without shell quoting", () => {
    expect(JSON.parse(buildHttpMcpDescriptor("http://127.0.0.1:3210/mcp", "token"))).toEqual({
      type: "streamable-http",
      url: "http://127.0.0.1:3210/mcp",
      headers: { Authorization: "Bearer token" },
    });
    expect(JSON.parse(buildStdioMcpConfig("/Applications/Float DAW.app/Float", "/Music/My Project.floatproj")))
      .toEqual({
        mcpServers: {
          "float-daw": {
            command: "/Applications/Float DAW.app/Float",
            args: ["--mcp-stdio", "--project", "/Music/My Project.floatproj"],
          },
        },
      });
  });
});

describe("preview cache budget", () => {
  it("decodes little-endian f32 preview audio returned by binary IPC", () => {
    const payload = new Uint8Array(8);
    const view = new DataView(payload.buffer);
    view.setFloat32(0, 0.25, true);
    view.setFloat32(4, -0.5, true);
    expect(Array.from(decodePreviewPcm(payload))).toEqual([0.25, -0.5]);
  });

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
        default_value: 0,
        description: "gain",
      },
      {
        id: "other:vst3:0",
        name: "Other",
        unit: "",
        minimum: 0,
        maximum: 1,
        default_value: 0,
        description: "",
      },
    ];

    const parameters = metadataForEffect(effect, metadata);

    expect(parameters).toHaveLength(1);
    expect(parameters[0].paramId).toBe("vst3:0");
    expect(parameters[0].value).toBe(0.25);
    expect(parameters[0].metadata.name).toBe("Gain");
  });

  it("shows an unset parameter at the engine default, not at the range floor", () => {
    const metadata: ParameterMetadata[] = [
      {
        id: `${effect.id}:vst3:9`,
        name: "Mix",
        unit: "normalized",
        minimum: 0,
        maximum: 1,
        default_value: 0.35,
        description: "mix",
      },
    ];

    const unset = metadataForEffect(effect, metadata).find((item) => item.paramId === "vst3:9");

    expect(unset?.value).toBe(0.35);
    expect(unset?.metadata.name).toBe("Mix (0–1)");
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

  it("lists EQ, compressor, the six new effects and the preamp", () => {
    expect(BUILTIN_EFFECT_CATALOG.map(effect => effect.id)).toEqual([
      "float.eq", "float.comp", "float.delay", "float.reverb", "float.limiter", "float.saturator", "float.chorus", "float.gate", "float.preamp",
    ]);
  });

  it("inserts and reorders effects through undoable Core commands", () => {
    expect(makeInsertBuiltinEffectCommand(track.track_id, "float.reverb", "reverb-id", 2).commands[0]).toEqual({
      kind: "insert_effect",
      payload: { track: "track-fx", instance: "reverb-id", plugin_id: "builtin:float.reverb", at: 2 },
    });
    expect(makeReorderEffectChainCommand(track, [...effects].reverse(), "Move delay").commands[0]).toEqual({
      kind: "reorder_plugin_chain",
      payload: { track: "track-fx", instances: ["delay-id", "eq-id"] },
    });
  });

  it("addresses duplicate plug-ins by instance and keeps reordering non-destructive", () => {
    const duplicate = { ...effects[0], id: "second-eq", params: { gain: -6 } };
    const batch = makeReorderEffectChainCommand(track, [duplicate, effects[0]], "Move EQ");
    expect(batch.commands).toEqual([{
      kind: "reorder_plugin_chain",
      payload: { track: "track-fx", instances: ["second-eq", "eq-id"] },
    }]);
    expect(isDestructiveBatch(batch)).toBe(false);
  });

  it("inserts a catalog VST3 effect through insert_effect with its stable plugin id", () => {
    expect(makeInsertPluginCommand(
      "track-fx",
      "vst3:5653544F7A6F6E65657175616C697A",
      "ozone-id",
      2,
      "Ozone 11 Equalizer",
    ).commands[0]).toEqual({
      kind: "insert_effect",
      payload: {
        track: "track-fx",
        instance: "ozone-id",
        plugin_id: "vst3:5653544F7A6F6E65657175616C697A",
        at: 2,
      },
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

describe("Side Panel Resizing calculations", () => {
  it("calculates browser width based on limits and layout", () => {
    // Normal case
    expect(calculateBrowserWidth(200, 356, 1200)).toBe(200);
    // Min width limit
    expect(calculateBrowserWidth(100, 356, 1200)).toBe(150);
    // Max width limit (window is wide enough: 1400px)
    expect(calculateBrowserWidth(500, 356, 1400)).toBe(400);
    // Keep center panel width limit (min center width is 520px, window 1000px, context 400px -> max browser is 80px, clamps to min 150px)
    expect(calculateBrowserWidth(300, 400, 1000)).toBe(150);
    // Keep center panel width limit (window 1200px, context 400px -> max browser is 280px)
    expect(calculateBrowserWidth(300, 400, 1200)).toBe(280);
  });

  it("calculates context width based on limits and layout", () => {
    // Normal case (desired width = 1200 - 850 = 350px)
    expect(calculateContextWidth(850, 238, 1200)).toBe(350);
    // Min width limit
    expect(calculateContextWidth(1100, 238, 1200)).toBe(200);
    // Max width limit (window is wide enough: 1500px)
    expect(calculateContextWidth(700, 238, 1500)).toBe(600);
    // Keep editor and separator width (window 1000px, browser 200px -> max context is 272px)
    expect(calculateContextWidth(600, 200, 1000)).toBe(272);
  });

  it("calculates grid columns under narrow width constraints", () => {
    // isNarrow: true, browserOpen: true -> browser width params.browserWidth, context width 0px, left handle displayed, right hidden
    const result1 = calculateGridColumns({
      browserOpen: true,
      isNarrow: true,
      browserWidth: 238,
      contextWidth: 356,
    });
    expect(result1.columns).toBe("238px 1px minmax(520px, 1fr) 0px 0px");
    expect(result1.showLeftResizer).toBe(true);
    expect(result1.showRightResizer).toBe(false);

    // isNarrow: true, browserOpen: false -> browser width 0px, context width params.contextWidth, left handle hidden, right displayed
    const result2 = calculateGridColumns({
      browserOpen: false,
      isNarrow: true,
      browserWidth: 238,
      contextWidth: 356,
    });
    expect(result2.columns).toBe("0px 0px minmax(520px, 1fr) 1px 356px");
    expect(result2.showLeftResizer).toBe(false);
    expect(result2.showRightResizer).toBe(true);
  });

  it("calculates browser width ignoring hidden context width under narrow mode", () => {
    // windowWidth = 1000, minCenterWidth = 520.
    // If context was counted (contextWidth = 400), maxAllowed would be 1000 - 520 - 400 = 80px (resulting in min clamp 150px).
    // Under narrow mode, context is hidden, so we call calculateBrowserWidth with contextWidth = 0.
    // maxAllowed becomes 1000 - 520 - 0 = 480px.
    // Thus clientX = 300 should be allowed and result in 300px.
    expect(calculateBrowserWidth(300, 0, 1000)).toBe(300);
  });

  it("calculates grid columns under normal width constraints", () => {
    // isNarrow: false, browserOpen: true -> user width settings, both handles displayed
    const result1 = calculateGridColumns({
      browserOpen: true,
      isNarrow: false,
      browserWidth: 250,
      contextWidth: 380,
    });
    expect(result1.columns).toBe("250px 1px minmax(520px, 1fr) 1px 380px");
    expect(result1.showLeftResizer).toBe(true);
    expect(result1.showRightResizer).toBe(true);

    // isNarrow: false, browserOpen: false -> browser width 0px, context width 380px, left handle hidden, right displayed
    const result2 = calculateGridColumns({
      browserOpen: false,
      isNarrow: false,
      browserWidth: 250,
      contextWidth: 380,
    });
    expect(result2.columns).toBe("0px 0px minmax(520px, 1fr) 1px 380px");
    expect(result2.showLeftResizer).toBe(false);
    expect(result2.showRightResizer).toBe(true);
  });
});

describe("instrument and destructive batch helpers", () => {
  it("identifies built-in instruments correctly", () => {
    const synthEffect: EffectInstance = {
      id: "inst-1",
      plugin_id: { backend: "built_in", id: "float.synth" },
      stable_slot_id: "synth",
      state_ref: null,
      latency_samples: 0,
      enabled: true,
      params: {},
    };
    const drumsEffect: EffectInstance = {
      id: "inst-2",
      plugin_id: { backend: "built_in", id: "float.drums" },
      stable_slot_id: "drums",
      state_ref: null,
      latency_samples: 0,
      enabled: true,
      params: {},
    };
    const eqEffect: EffectInstance = {
      id: "fx-1",
      plugin_id: { backend: "built_in", id: "float.eq" },
      stable_slot_id: "eq",
      state_ref: null,
      latency_samples: 0,
      enabled: true,
      params: {},
    };

    expect(isInstrumentEffect(synthEffect)).toBe(true);
    expect(isInstrumentEffect(drumsEffect)).toBe(true);
    expect(isInstrumentEffect(eqEffect)).toBe(false);
  });

  it("uses a well-formed AU component type when the catalog is absent", () => {
    const effect: EffectInstance = { id: "au", stable_slot_id: "slot", plugin_id: { backend: "au", id: "aumu:NiK8:-NI-" }, params: {}, enabled: true, state_ref: null, latency_samples: 0 };
    expect(isEffectRoleKnown(effect)).toBe(true);
    expect(isInstrumentEffect(effect)).toBe(true);
    for (const id of ["aufx:Ni$Q:-NI-", "aumf:Ni$Q:-NI-"]) {
      const fx = { ...effect, plugin_id: { backend: "au" as const, id } };
      expect(isEffectRoleKnown(fx)).toBe(true);
      expect(isInstrumentEffect(fx)).toBe(false);
    }
    for (const id of ["aumu:short:-NI-", "aumu:NiK8", "xxxx:NiK8:-NI-"]) {
      expect(isEffectRoleKnown({ ...effect, plugin_id: { backend: "au", id } })).toBe(false);
    }
  });

  it("identifies a legacy VST3 bundle path using its unique catalog descriptor", () => {
    const effect: EffectInstance = {
      id: "kontakt", stable_slot_id: "kontakt", plugin_id: { backend: "vst3", id: "/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3" },
      params: {}, enabled: true, state_ref: null, latency_samples: 0,
    };
    const catalog: Parameters<typeof isEffectRoleKnown>[1] = [{ id: "vst3:5653544E694B386B6F6E74616B742038", backend: "vst3", name: "Kontakt 8", role: "instrument", available: true, enabled: true, bundle_path: effect.plugin_id.id }];
    expect(isEffectRoleKnown(effect, catalog)).toBe(true);
    expect(isInstrumentEffect(effect, catalog)).toBe(true);
  });

  it("does not classify a unique unavailable VST3 bundle descriptor", () => {
    const path = "/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3";
    const effect: EffectInstance = { id: "kontakt", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: path }, params: {}, enabled: true, state_ref: null, latency_samples: 0 };
    const catalog = [{ id: "vst3:instrument-class", backend: "vst3" as const, name: "Kontakt", role: "instrument" as const, available: false, enabled: true, bundle_path: path }];
    expect(isEffectRoleKnown(effect, catalog)).toBe(false);
    expect(isInstrumentEffect(effect, catalog)).toBe(false);
  });

  it("refuses instrument replacement for a unique unavailable VST3 bundle descriptor", () => {
    const path = "/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3";
    const effect: EffectInstance = { id: "kontakt", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: path }, params: {}, enabled: true, state_ref: null, latency_samples: 0 };
    const catalog = [{ id: "vst3:instrument-class", backend: "vst3" as const, name: "Kontakt", role: "instrument" as const, available: false, enabled: true, bundle_path: path }];
    const track = { track_id: "track", kind: "midi", name: "Drums", effects: [effect], gain_db: 0, pan: 0, mute: false, solo: false, plugin_health: [], automation: [], clips: [] } as TrackDetail;
    expect(() => makeInsertOrReplaceInstrumentCommand(track, "builtin:float.synth", "new", "Synth", catalog)).toThrow("unconfirmed");
  });

  it("does not infer a role from an ambiguous VST3 bundle", () => {
    const path = "/Library/Audio/Plug-Ins/VST3/Multi.vst3";
    const effect: EffectInstance = { id: "multi", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: path }, params: {}, enabled: true, state_ref: null, latency_samples: 0 };
    const catalog = [
      { id: "vst3:instrument-class", backend: "vst3" as const, name: "Instrument", role: "instrument" as const, available: true, enabled: true, bundle_path: path },
      { id: "vst3:effect-class", backend: "vst3" as const, name: "Effect", role: "effect" as const, available: true, enabled: true, bundle_path: path },
    ];
    expect(isEffectRoleKnown(effect, catalog)).toBe(false);
    expect(isInstrumentEffect(effect, catalog)).toBe(false);
  });

  it("recognizes an exact VST3 class ID even with a shared bundle", () => {
    const path = "/Library/Audio/Plug-Ins/VST3/Multi.vst3";
    const effect: EffectInstance = { id: "multi", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: "instrument-class" }, params: {}, enabled: true, state_ref: null, latency_samples: 0 };
    const catalog = [
      { id: "vst3:instrument-class", backend: "vst3" as const, name: "Instrument", role: "instrument" as const, available: true, enabled: true, bundle_path: path },
      { id: "vst3:effect-class", backend: "vst3" as const, name: "Effect", role: "effect" as const, available: true, enabled: true, bundle_path: path },
    ];
    expect(isEffectRoleKnown(effect, catalog)).toBe(true);
    expect(isInstrumentEffect(effect, catalog)).toBe(true);
  });

  it("does not trust the synthetic effect role of a failed VST3 scan", () => {
    const path = "/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3";
    const effect: EffectInstance = { id: "kontakt", stable_slot_id: "slot", plugin_id: { backend: "vst3", id: path }, params: {}, enabled: true, state_ref: null, latency_samples: 0 };
    const placeholder = { id: `vst3:${path}`, backend: "vst3" as const, name: "Kontakt 8", role: "effect" as const, available: false, enabled: false, bundle_path: path, availability_reason: "plugin scanner could not inspect this bundle" };
    const track = { track_id: "track", kind: "midi", name: "Drums", effects: [effect], gain_db: 0, pan: 0, mute: false, solo: false, plugin_health: [], automation: [], clips: [] } as TrackDetail;
    expect(isEffectRoleKnown(effect, [placeholder])).toBe(false);
    expect(() => makeInsertOrReplaceInstrumentCommand(track, "builtin:float.synth", "new", "Synth", [placeholder])).toThrow("unconfirmed");
  });

  it("keeps missing catalog roles unknown until metadata identifies them", () => {
    const effect: EffectInstance = {
      id: "missing-synth", stable_slot_id: "missing-slot", plugin_id: { backend: "vst3", id: "synth" },
      params: {}, enabled: true, state_ref: null, latency_samples: 0,
    };
    expect(isEffectRoleKnown(effect)).toBe(false);
    expect(() => makeInsertOrReplaceInstrumentCommand({ track_id: "unknown-track", kind: "midi", name: "Unknown", effects: [effect], gain_db: 0, pan: 0, mute: false, solo: false, plugin_health: [], automation: [], clips: [] },
      "builtin:float.synth", "new-instance", "Synth", [])).toThrow("unconfirmed");
    expect(isEffectRoleKnown(effect, [{ id: "vst3:synth", backend: "vst3", name: "Synth", role: "instrument", available: false, enabled: true, bundle_path: null }])).toBe(true);
    expect(isEffectRoleKnown({ ...effect, plugin_id: { backend: "built_in", id: "float.eq" } })).toBe(true);
    expect(isEffectRoleKnown({ ...effect, plugin_id: { backend: "built_in", id: "float.synth" } })).toBe(true);
    expect(isEffectRoleKnown({ ...effect, plugin_id: { backend: "built_in", id: "unknown" } })).toBe(false);
  });

  it("identifies destructive batches including remove_effect and delete_track", () => {
    const dummyTrack = {
      track_id: "tr-1",
      effects: [],
    } as unknown as TrackDetail;

    // Removal targets one explicit instance.
    const removeBatch = makeRemoveEffectsCommand(dummyTrack.track_id, ["device-id"], "Remove device");
    expect(isDestructiveBatch(removeBatch)).toBe(true);

    const deleteTrackBatch: Batch = {
      label: "Delete Track",
      commands: [{ kind: "delete_track", payload: { track: "tr-1" } }],
    };
    expect(isDestructiveBatch(deleteTrackBatch)).toBe(true);

    const deleteClipBatch: Batch = {
      label: "Delete Clip",
      commands: [{ kind: "delete_clip", payload: { clip: "cl-1" } }],
    };
    expect(isDestructiveBatch(deleteClipBatch)).toBe(true);

    const removeSendBatch: Batch = {
      label: "Remove Send",
      commands: [{ kind: "remove_send", payload: { source: "a", destination: "b" } }],
    };
    expect(isDestructiveBatch(removeSendBatch)).toBe(true);

    // Safe operations
    const insertBatch = makeInsertBuiltinEffectCommand("tr-1", "float.eq", "inst-eq", 0);
    expect(isDestructiveBatch(insertBatch)).toBe(false);

    const addTrackBatch: Batch = {
      label: "Add Track",
      commands: [{ kind: "add_track", payload: { id: "tr-2", kind: "midi", name: "MIDI 2" } }],
    };
    expect(isDestructiveBatch(addTrackBatch)).toBe(false);
  });

  it("replaces an existing instrument while preserving the following effect order", () => {
    const track = {
      track_id: "midi-track",
      kind: "midi",
      effects: [
        {
          id: "synth-id",
          plugin_id: { backend: "built_in", id: "float.synth" },
          stable_slot_id: "synth",
          state_ref: null,
          latency_samples: 0,
          enabled: true,
          params: {},
        },
        {
          id: "eq-id",
          plugin_id: { backend: "built_in", id: "float.eq" },
          stable_slot_id: "eq",
          state_ref: null,
          latency_samples: 0,
          enabled: true,
          params: {},
        },
      ],
    } as TrackDetail;
    const catalog: PluginCatalogEntry[] = [{
      id: "vst3:KONTAKT8CLASSID",
      backend: "vst3",
      name: "Kontakt 8",
      role: "instrument",
      available: true,
      enabled: true,
      bundle_path: "C:\\Program Files\\Common Files\\VST3\\Kontakt 8.vst3",
    }];

    const replacement = makeInsertOrReplaceInstrumentCommand(track, catalog[0].id, "new-instance", catalog[0].name, catalog);
    expect(replacement.commands).toEqual([
      { kind: "remove_effect", payload: { track: "midi-track", instance: "synth-id" } },
      { kind: "insert_effect", payload: { track: "midi-track", instance: "new-instance", plugin_id: "vst3:KONTAKT8CLASSID", at: 0 } },
    ]);
  });
});

describe("platform shortcut labels", () => {
  it("uses Ctrl on Windows/Linux and Command on Apple platforms", () => {
    expect(primaryShortcutLabel("F", "Win32")).toBe("Ctrl+F");
    expect(primaryShortcutLabel("F", "Linux x86_64")).toBe("Ctrl+F");
    expect(primaryShortcutLabel("F", "MacIntel")).toBe("⌘F");
  });

  it("recognizes the Windows Ctrl+F event used to focus Browser search", () => {
    expect(isPrimaryShortcut({ ctrlKey: true, metaKey: false, key: "f" }, "f")).toBe(true);
    expect(isPrimaryShortcut({ ctrlKey: false, metaKey: false, key: "f" }, "f")).toBe(false);
  });
});
