// @vitest-environment jsdom

import { describe, expect, it, vi } from "vitest";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { EmptyTimelinePrompt } from "./EmptyTimelinePrompt";
import { ContextInspector, buildAbstractTrackBatch } from "./ContextInspector";
import type { InspectorSelection } from "./ContextInspector";
import type { TrackDetail, ClipDetail } from "../types";

// ---------------------------------------------------------------------------
// Minimal track / clip fixtures
// ---------------------------------------------------------------------------

function makeTrack(overrides: Partial<TrackDetail> = {}): TrackDetail {
  return {
    track_id: "track-1",
    kind: "audio",
    name: "ボーカル",
    gain_db: 0,
    pan: 0,
    mute: false,
    solo: false,
    effects: [],
    plugin_health: [],
    automation: [],
    clips: [],
    ...overrides,
  };
}

function makeClip(overrides: Partial<ClipDetail> = {}): ClipDetail {
  return {
    clip_id: "clip-abcdefgh",
    placement: { type: "absolute", start: 48000 },
    extent: { type: "samples", len: 96000 },
    content: { type: "audio", value: { media_id: "m1", source_start: 0, source_len: 96000, stretch: { type: "none" } } },
    fades: { fade_in: null, fade_out: null },
    gain_db: 0,
    muted: false,
    color: null,
    reversed: false,
    ...overrides,
  };
}

// ---------------------------------------------------------------------------
// EmptyTimelinePrompt
// ---------------------------------------------------------------------------

describe("EmptyTimelinePrompt", () => {
  it("renders without crashing (SSR)", () => {
    const html = renderToString(
      <EmptyTimelinePrompt
        onImportFile={() => {}}
        onRecord={() => {}}
        onAskAI={() => {}}
      />,
    );
    expect(html).toBeTruthy();
  });

  it("includes data-testid for E2E targeting", () => {
    const html = renderToString(
      <EmptyTimelinePrompt
        onImportFile={() => {}}
        onRecord={() => {}}
        onAskAI={() => {}}
      />,
    );
    expect(html).toContain("empty-timeline-prompt");
    expect(html).toContain("empty-timeline-import");
    expect(html).toContain("empty-timeline-ai");
  });

  it("disables all buttons when busy=true", () => {
    const html = renderToString(
      <EmptyTimelinePrompt
        busy={true}
        onImportFile={() => {}}
        onRecord={() => {}}
        onAskAI={() => {}}
      />,
    );
    // All three buttons should have disabled attribute
    const disabledCount = (html.match(/disabled=""/g) ?? []).length;
    expect(disabledCount).toBe(3);
  });

  it("calls the correct callback on each action", async () => {
    const onImport = vi.fn();
    const onRecord = vi.fn();
    const onAI = vi.fn();
    const container = document.createElement("div");
    const root = createRoot(container);

    await act(async () => {
      root.render(
        <EmptyTimelinePrompt
          onImportFile={onImport}
          onRecord={onRecord}
          onAskAI={onAI}
        />,
      );
    });

    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-testid='empty-timeline-record']")?.click();
      container.querySelector<HTMLButtonElement>("[data-testid='empty-timeline-import']")?.click();
      container.querySelector<HTMLButtonElement>("[data-testid='empty-timeline-ai']")?.click();
    });

    expect(onRecord).toHaveBeenCalledOnce();
    expect(onImport).toHaveBeenCalledOnce();
    expect(onAI).toHaveBeenCalledOnce();

    await act(async () => root.unmount());
  });
});

// ---------------------------------------------------------------------------
// ContextInspector
// ---------------------------------------------------------------------------

describe("ContextInspector – no selection state", () => {
  it("renders no-selection panel when kind=none", () => {
    const sel: InspectorSelection = { kind: "none" };
    const html = renderToString(
      <ContextInspector
        selection={sel}
        sampleRate={48000}
        busy={false}
        onApplyBatch={() => {}}
        onOpenPartner={() => {}}
        onShowDeviceChain={() => {}}
        onShowClipDetail={() => {}}
      />,
    );
    expect(html).toContain("ci-no-selection");
  });
});

describe("ContextInspector – track selection state", () => {
  it("maps friendly presence to normal EQ and compressor commands", () => {
    const batch = buildAbstractTrackBatch(makeTrack(), "presence", 0.75);
    expect(batch.commands.filter((command) => command.kind === "insert_effect")).toHaveLength(2);
    expect(batch.commands.some((command) => command.kind === "set_effect_param" && command.payload.param_id === "mid_gain_db")).toBe(true);
    expect(batch.commands.some((command) => command.kind === "set_effect_param" && command.payload.param_id === "threshold_db")).toBe(true);
  });

  it("edits the same existing EQ state without inserting a duplicate", () => {
    const track = makeTrack({ effects: [{ id: "eq-1", plugin_id: { backend: "built_in", id: "float.eq" }, stable_slot_id: "eq", params: { high_gain_db: 0 }, state_ref: null, latency_samples: 0, enabled: true }] });
    const batch = buildAbstractTrackBatch(track, "brightness", 1);
    expect(batch.commands).toEqual([{ kind: "set_effect_param", payload: { instance: "eq-1", param_id: "high_gain_db", value: 6 } }]);
  });

  it("lets Space own the reverb mix instead of Width overwriting it", () => {
    const fresh = buildAbstractTrackBatch(makeTrack(), "width", 1);
    const widthMix = fresh.commands.find(
      (command) => command.kind === "set_effect_param" && command.payload.param_id === "mix",
    );
    // A reverb created by Width seeds mix from the Space position shown for the track.
    expect(widthMix).toEqual({
      kind: "set_effect_param",
      payload: { instance: expect.any(String), param_id: "mix", value: 0.35 * 0.35 },
    });

    const withReverb = makeTrack({
      effects: [{ id: "rv-1", plugin_id: { backend: "built_in", id: "float.reverb" }, stable_slot_id: "rv", params: { room_size: 0.8, width: 0.5, mix: 0.28 }, state_ref: null, latency_samples: 0, enabled: true }],
    });
    const again = buildAbstractTrackBatch(withReverb, "width", 0.25);
    expect(again.commands).toEqual([
      { kind: "set_effect_param", payload: { instance: "rv-1", param_id: "width", value: 0.25 } },
    ]);
  });

  it("keeps Space's room size and mix consistent with what the slider reads back", () => {
    const batch = buildAbstractTrackBatch(makeTrack(), "space", 0.6);
    const params = batch.commands
      .filter((command) => command.kind === "set_effect_param")
      .map((command) => [command.payload.param_id, command.payload.value]);
    expect(params).toEqual([
      ["room_size", 0.6],
      ["mix", 0.6 * 0.35],
    ]);
  });

  it("renders track panel with name and gain", () => {
    const track = makeTrack({ name: "ドラム", gain_db: -6, pan: 0.3 });
    const sel: InspectorSelection = { kind: "track", track };
    const html = renderToString(
      <ContextInspector
        selection={sel}
        sampleRate={48000}
        busy={false}
        onApplyBatch={() => {}}
        onOpenPartner={() => {}}
        onShowDeviceChain={() => {}}
        onShowClipDetail={() => {}}
      />,
    );
    expect(html).toContain("ci-track-panel");
    expect(html).toContain("ドラム");
    expect(html).toContain("-6.0 dB");
  });

  it("renders mute and solo buttons", () => {
    const track = makeTrack({ mute: true, solo: false });
    const sel: InspectorSelection = { kind: "track", track };
    const html = renderToString(
      <ContextInspector
        selection={sel}
        sampleRate={48000}
        busy={false}
        onApplyBatch={() => {}}
        onOpenPartner={() => {}}
        onShowDeviceChain={() => {}}
        onShowClipDetail={() => {}}
      />,
    );
    expect(html).toContain("ci-track-mute");
    expect(html).toContain("ci-track-solo");
    // Muted button should have "active" class
    expect(html).toContain("ci-toggle-btn active");
  });

  it("shows effect count", () => {
    const track = makeTrack({
      effects: [
        {
          id: "e1",
          plugin_id: { backend: "built_in", id: "float.eq" },
          stable_slot_id: "s1",
          params: {},
          state_ref: null,
          latency_samples: 0,
          enabled: true,
        },
        {
          id: "e2",
          plugin_id: { backend: "built_in", id: "float.comp" },
          stable_slot_id: "s2",
          params: {},
          state_ref: null,
          latency_samples: 0,
          enabled: true,
        },
      ],
    });
    const sel: InspectorSelection = { kind: "track", track };
    const html = renderToString(
      <ContextInspector
        selection={sel}
        sampleRate={48000}
        busy={false}
        onApplyBatch={() => {}}
        onOpenPartner={() => {}}
        onShowDeviceChain={() => {}}
        onShowClipDetail={() => {}}
      />,
    );
    // English locale: "2 effects"
    expect(html).toContain("2");
    expect(html).toContain("effects");
  });
});

describe("ContextInspector – clip selection state", () => {
  it("renders clip panel with gain and start", () => {
    const track = makeTrack();
    const clip = makeClip({ gain_db: -3 });
    const sel: InspectorSelection = { kind: "clip", track, clip };
    const html = renderToString(
      <ContextInspector
        selection={sel}
        sampleRate={48000}
        busy={false}
        onApplyBatch={() => {}}
        onOpenPartner={() => {}}
        onShowDeviceChain={() => {}}
        onShowClipDetail={() => {}}
      />,
    );
    expect(html).toContain("ci-clip-panel");
    expect(html).toContain("-3.0 dB");
    // Track name should appear in header
    expect(html).toContain("ボーカル");
  });

  it("renders mute toggle for audio clips", () => {
    const track = makeTrack();
    const clip = makeClip({ muted: false });
    const sel: InspectorSelection = { kind: "clip", track, clip };
    const html = renderToString(
      <ContextInspector
        selection={sel}
        sampleRate={48000}
        busy={false}
        onApplyBatch={() => {}}
        onOpenPartner={() => {}}
        onShowDeviceChain={() => {}}
        onShowClipDetail={() => {}}
      />,
    );
    expect(html).toContain("ci-clip-mute");
  });
});
