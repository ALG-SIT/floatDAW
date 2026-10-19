// @vitest-environment jsdom

import { describe, expect, it, vi } from "vitest";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { EmptyTimelinePrompt } from "./EmptyTimelinePrompt";
import { ContextInspector, buildAbstractTrackBatch } from "./ContextInspector";
import type { InspectorSelection } from "./ContextInspector";
import type { Batch, TrackDetail, ClipDetail, EffectInstance } from "../types";

// @ts-expect-error React act support is enabled by the jsdom test environment.
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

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
        
      />,
    );
    expect(html).toContain("track-channel-controls-inspector");
    expect(html).toContain('aria-pressed="true"');
    expect(html).toContain('aria-pressed="false"');
  });

  it("orders insert slots, routing, output, channel controls, and the track name like a mixer strip", () => {
    const html = renderToString(
      <ContextInspector selection={{ kind: "track", track: makeTrack({ effects: [{ id: "eq-1", plugin_id: { backend: "built_in", id: "float.eq" }, stable_slot_id: "eq", params: {}, state_ref: null, latency_samples: 0, enabled: true }] }) }} sampleRate={48000} busy={false}
        onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}}
        routingControls={<div data-testid="test-sends">Sends</div>}
        pluginActions={{ openingEditorId: null, getDisplayName: effect => effect.plugin_id.id, isInstrument: () => false,
          onOpenEditor: () => {}, onToggleEnabled: () => {}, onRemove: () => {}, onReorder: () => {}, onAddEffect: () => {} }} />,
    );
    const positions = [
      html.indexOf('data-testid="ci-device-chain-section"'),
      html.indexOf('data-testid="ci-track-routing"'),
      html.indexOf('data-testid="ci-track-output"'),
      html.indexOf('data-testid="ci-track-channel-controls"'),
      html.indexOf('data-testid="ci-track-name"'),
      html.indexOf('data-testid="ci-plugin-parameters"'),
    ];
    expect(positions.every(position => position >= 0)).toBe(true);
    expect(positions).toEqual([...positions].sort((left, right) => left - right));
    expect(html).toContain("Output");
    expect(html).toContain("Master");
    expect(html).toContain("device-card-compact");
    expect(html).toContain('data-testid="ci-plugin-parameters"');
    expect(html).toContain("Parameters");
    expect(html).toContain("Sends");
  });

  it("labels the master output as stereo", () => {
    const html = renderToString(
      <ContextInspector selection={{ kind: "track", track: makeTrack({ kind: "master" }) }} sampleRate={48000} busy={false}
        onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}} />,
    );
    expect(html).toContain("Stereo");
  });

  it("keeps optional sound-character controls collapsed by default", () => {
    const html = renderToString(
      <ContextInspector selection={{ kind: "track", track: makeTrack() }} sampleRate={48000} busy={false}
        onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}}  />,
    );
    expect(html).toContain("<details class=\"ci-abstract-details\">");
    expect(html).not.toContain("role=\"tablist\"");
    expect(html.match(/Show device chain/g)).toHaveLength(1);
  });

  it("refreshes abstract control values when the same track's effect state changes", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const eq = (midGain: number) => ({
      id: "eq-1", plugin_id: { backend: "built_in" as const, id: "float.eq" }, stable_slot_id: "eq",
      params: { mid_gain_db: midGain }, state_ref: null, latency_samples: 0, enabled: true,
    });
    const render = (track: TrackDetail) => <ContextInspector selection={{ kind: "track", track }} sampleRate={48000} busy={false}
      onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}}  />;
    await act(async () => root.render(render(makeTrack({ effects: [eq(0)] }))));
    const details = container.querySelector<HTMLDetailsElement>(".ci-abstract-details")!;
    await act(async () => { details.open = true; details.dispatchEvent(new Event("toggle", { bubbles: false })); });
    const presence = container.querySelector<HTMLInputElement>(".ci-abstract-controls input[type=range]")!;
    expect(presence.value).toBe("0.5");
    await act(async () => root.render(render(makeTrack({ effects: [eq(-4)] }))));
    expect(container.querySelector<HTMLInputElement>(".ci-abstract-controls input[type=range]")!.value).toBe("0");
    await act(async () => root.unmount());
    container.remove();
  });

  it("restores authoritative track gain when the command is refused", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const onApplyBatch = vi.fn(async (_batch: Batch) => false);
    await act(async () => root.render(<ContextInspector selection={{ kind: "track", track: makeTrack({ gain_db: -6 }) }} sampleRate={48000} busy={false}
      onApplyBatch={onApplyBatch} onOpenPartner={() => {}} onShowDeviceChain={() => {}}  />));
    const gain = container.querySelector<HTMLElement>('[data-testid="ci-track-channel-controls"] .channel-fader [role="slider"]')!;
    await act(async () => {
      gain.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
      gain.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowDown", bubbles: true }));
    });
    expect(container.querySelector('[data-testid="ci-track-channel-controls"] .fader-value')?.textContent).toBe("-6.0 dB");
    expect(onApplyBatch.mock.calls[0][0].commands).toEqual([{ kind: "set_track_param", payload: { track: "track-1", value: { type: "volume", value: -6.5 } } }]);
    await act(async () => root.unmount());
    container.remove();
  });

  it("keeps mix gestures live while busy but disables mute and solo", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const onApplyBatch = vi.fn();
    const mixActions = { preview: vi.fn(), commit: vi.fn(), cancel: vi.fn() };
    await act(async () => root.render(<ContextInspector selection={{ kind: "track", track: makeTrack() }} sampleRate={48000} busy
      onApplyBatch={onApplyBatch} onOpenPartner={() => {}} onShowDeviceChain={() => {}} mixActions={mixActions} />));
    const wrapper = container.querySelector<HTMLElement>(".track-channel-controls-inspector .channel-fader")!;
    const gain = wrapper.querySelector<HTMLElement>("[role=slider]")!;
    expect(wrapper.hasAttribute("inert")).toBe(false);
    expect(container.querySelector<HTMLButtonElement>(".channel-buttons button")?.disabled).toBe(true);
    await act(async () => {
      gain.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
      gain.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowDown", bubbles: true }));
    });
    expect(mixActions.preview).toHaveBeenCalledWith(expect.anything(), "volume", expect.any(Number));
    expect(mixActions.commit).toHaveBeenCalledWith(expect.anything(), "volume", expect.any(Number));
    expect(onApplyBatch).not.toHaveBeenCalled();
    await act(async () => root.unmount());
    container.remove();
  });

  it("routes fader and pan previews through the selected track mix callbacks", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const track = makeTrack();
    const mixActions = { preview: vi.fn(), commit: vi.fn(), cancel: vi.fn() };
    await act(async () => root.render(<ContextInspector selection={{ kind: "track", track }} sampleRate={48000} busy={false}
      onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}} mixActions={mixActions} />));
    const gain = container.querySelector<HTMLElement>(".channel-fader [role=slider]")!;
    const pan = container.querySelector<HTMLInputElement>(".track-channel-controls-inspector input.knob")!;
    await act(async () => {
      gain.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
      gain.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowDown", bubbles: true }));
      pan.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
      pan.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowRight", bubbles: true }));
    });
    expect(mixActions.preview).toHaveBeenCalledWith(track, "volume", -0.5);
    expect(mixActions.commit).toHaveBeenCalledWith(track, "volume", -0.5);
    expect(mixActions.preview).toHaveBeenCalledWith(track, "pan", expect.any(Number));
    expect(mixActions.commit).toHaveBeenCalledWith(track, "pan", expect.any(Number));
    await act(async () => root.unmount());
    container.remove();
  });

  it("renders parent-owned pending mix values so commit failures roll back with the Mixer", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const track = makeTrack({ gain_db: -3, pan: -0.2 });
    const mixActions = { gain: -9, pan: 0.6, preview: vi.fn(), commit: vi.fn(), cancel: vi.fn() };
    const render = () => <ContextInspector selection={{ kind: "track", track }} sampleRate={48000} busy={false}
      onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}} mixActions={mixActions} />;
    await act(async () => root.render(render()));
    expect(container.querySelector('[data-testid="ci-track-channel-controls"] .fader-value')?.textContent).toBe("-9.0 dB");
    expect(container.querySelector<HTMLInputElement>(".track-channel-controls-inspector input.knob")?.value).toBe("0.6");
    mixActions.gain = -3;
    mixActions.pan = -0.2;
    await act(async () => root.render(render()));
    expect(container.querySelector('[data-testid="ci-track-channel-controls"] .fader-value')?.textContent).toBe("-3.0 dB");
    expect(container.querySelector<HTMLInputElement>(".track-channel-controls-inspector input.knob")?.value).toBe("-0.2");
    await act(async () => root.unmount());
    container.remove();
  });

  it("does not let a stale rejected edit overwrite a newly selected track", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    let rejectEdit!: (error: Error) => void;
    const onApplyBatch = vi.fn(() => new Promise<boolean>((_resolve, reject) => { rejectEdit = reject; }));
    const render = (track: TrackDetail) => <ContextInspector selection={{ kind: "track", track }} sampleRate={48000} busy={false}
      onApplyBatch={onApplyBatch} onOpenPartner={() => {}} onShowDeviceChain={() => {}}  />;
    await act(async () => root.render(render(makeTrack({ gain_db: -3 }))));
    const gain = () => container.querySelector<HTMLElement>('[data-testid="ci-track-channel-controls"] .channel-fader [role="slider"]')!;
    await act(async () => {
      gain().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
      gain().dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowDown", bubbles: true }));
    });
    await act(async () => root.render(render(makeTrack({ track_id: "track-2", name: "Second", gain_db: -12 }))));
    expect(container.querySelector('[data-testid="ci-track-channel-controls"] .fader-value')?.textContent).toBe("-12.0 dB");
    await act(async () => rejectEdit(new Error("command refused")));
    expect(container.querySelector('[data-testid="ci-track-channel-controls"] .fader-value')?.textContent).toBe("-12.0 dB");
    await act(async () => root.unmount());
    container.remove();
  });

  it("renames tracks through CommandBus and ignores a stale rejection after reselection", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    let rejectRename!: (value: boolean) => void;
    const onApplyBatch = vi.fn((_batch: Batch) => new Promise<boolean>((resolve) => { rejectRename = resolve; }));
    const render = (track: TrackDetail) => <ContextInspector selection={{ kind: "track", track }} sampleRate={48000} busy={false}
      onApplyBatch={onApplyBatch} onOpenPartner={() => {}} onShowDeviceChain={() => {}} />;
    await act(async () => root.render(render(makeTrack({ name: "First" }))));
    const name = container.querySelector<HTMLInputElement>("[data-testid='ci-track-name']")!;
    await act(async () => {
      name.focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(name, "Renamed");
      name.dispatchEvent(new Event("input", { bubbles: true }));
      name.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await act(async () => {
      name.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    await act(async () => name.blur());
    expect(onApplyBatch).toHaveBeenCalledOnce();
    expect(onApplyBatch.mock.calls[0][0].commands).toEqual([
      { kind: "rename_track", payload: { track: "track-1", name: "Renamed" } },
    ]);

    await act(async () => root.render(render(makeTrack({ track_id: "track-2", name: "Second" }))));
    await act(async () => rejectRename(false));
    expect(container.querySelector<HTMLInputElement>("[data-testid='ci-track-name']")?.value).toBe("Second");
    await act(async () => root.unmount());
    container.remove();
  });

  it("cancels a track rename on Escape without committing it on blur", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const onApplyBatch = vi.fn();
    await act(async () => root.render(<ContextInspector selection={{ kind: "track", track: makeTrack({ name: "Original" }) }}
      sampleRate={48000} busy={false} onApplyBatch={onApplyBatch} onOpenPartner={() => {}} onShowDeviceChain={() => {}} />));
    const name = container.querySelector<HTMLInputElement>("[data-testid='ci-track-name']")!;
    await act(async () => {
      name.focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(name, "Draft");
      name.dispatchEvent(new Event("input", { bubbles: true }));
      name.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    await act(async () => name.blur());
    expect(name.value).toBe("Original");
    expect(onApplyBatch).not.toHaveBeenCalled();
    await act(async () => root.unmount());
    container.remove();
  });

  it("commits inline plugin parameter edits through set_effect_param", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const onApplyBatch = vi.fn(async (_batch: Batch) => true);
    const effect = {
      id: "eq-1", plugin_id: { backend: "built_in" as const, id: "float.eq" }, stable_slot_id: "eq",
      params: { cutoff: 1_000 }, state_ref: null, latency_samples: 0, enabled: true,
    };
    const parameterMetadata = [{ id: "eq-1:cutoff", name: "Cutoff", unit: "Hz", minimum: 20, maximum: 20_000, default_value: 1_000, description: "" }];
    await act(async () => root.render(<ContextInspector selection={{ kind: "track", track: makeTrack({ effects: [effect] }) }}
      sampleRate={48000} busy={false} onApplyBatch={onApplyBatch} onOpenPartner={() => {}} onShowDeviceChain={() => {}}
      parameterMetadata={parameterMetadata} />));
    const details = container.querySelector<HTMLDetailsElement>(".ci-plugin-parameter-details")!;
    await act(async () => { details.open = true; details.dispatchEvent(new Event("toggle", { bubbles: false })); });
    await act(async () => container.querySelector<HTMLButtonElement>(".ci-plugin-parameter-details .knob-value")!.click());
    await act(async () => {
      const entry = container.querySelector<HTMLInputElement>(".ci-plugin-parameter-details .knob-value-input")!;
      entry.value = "1500";
      entry.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(onApplyBatch.mock.calls[0][0].commands).toEqual([
      { kind: "set_effect_param", payload: { instance: "eq-1", param_id: "cutoff", value: 1_500 } },
    ]);
    await act(async () => root.unmount());
    container.remove();
  });

  it("previews inline plugin parameter edits through the realtime callback", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const effect = {
      id: "eq-1", plugin_id: { backend: "built_in" as const, id: "float.eq" }, stable_slot_id: "eq",
      params: { cutoff: 1_000 }, state_ref: null, latency_samples: 0, enabled: true,
    };
    const onPreviewEffect = vi.fn();
    const parameterMetadata = [{ id: "eq-1:cutoff", name: "Cutoff", unit: "Hz", minimum: 20, maximum: 20_000, default_value: 1_000, description: "" }];
    await act(async () => root.render(<ContextInspector selection={{ kind: "track", track: makeTrack({ effects: [effect] }) }}
      sampleRate={48000} busy={false} onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}}
      parameterMetadata={parameterMetadata} onPreviewEffect={onPreviewEffect} />));
    const parameterGroup = container.querySelector<HTMLDetailsElement>(".ci-plugin-parameters-section")!;
    await act(async () => { parameterGroup.open = true; parameterGroup.dispatchEvent(new Event("toggle", { bubbles: false })); });
    const details = container.querySelector<HTMLDetailsElement>(".ci-plugin-parameter-details")!;
    await act(async () => { details.open = true; details.dispatchEvent(new Event("toggle", { bubbles: false })); });
    const slider = container.querySelector<HTMLInputElement>(".ci-plugin-parameter-details input.knob")!;
    await act(async () => {
      slider.focus();
      slider.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(onPreviewEffect).toHaveBeenCalledWith(effect, "cutoff", expect.any(Number));
    await act(async () => root.unmount());
    container.remove();
  });

  it("connects the visible device chain to editor, bypass, reorder, remove, and insert callbacks", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const effects = ["eq-1", "comp-1"].map((id) => ({
      id, plugin_id: { backend: "built_in" as const, id }, stable_slot_id: id,
      params: {}, state_ref: null, latency_samples: 0, enabled: true,
    }));
    const onOpenEditor = vi.fn();
    const onToggleEnabled = vi.fn();
    const onRemove = vi.fn();
    const onReorder = vi.fn();
    const onAddEffect = vi.fn();
    await act(async () => root.render(<ContextInspector selection={{ kind: "track", track: makeTrack({ effects }) }}
      sampleRate={48000} busy={false} onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}}
      pluginActions={{ openingEditorId: null, getDisplayName: (effect) => effect.plugin_id.id, isInstrument: () => false,
        onOpenEditor, onToggleEnabled, onRemove, onReorder, onAddEffect }} />));
    await act(async () => {
      container.querySelector<HTMLButtonElement>(".device-power")!.click();
      container.querySelector<HTMLButtonElement>(".device-card-body")!.click();
      container.querySelector<HTMLElement>("article.device-card")!.dispatchEvent(new KeyboardEvent("keydown", {
        key: "ArrowDown", altKey: true, bubbles: true, cancelable: true,
      }));
      container.querySelector<HTMLButtonElement>(".device-remove")!.click();
      container.querySelector<HTMLButtonElement>(".ci-add-effect")!.click();
    });
    expect(onToggleEnabled).toHaveBeenCalledOnce();
    expect(onOpenEditor).toHaveBeenCalledOnce();
    expect(onReorder).toHaveBeenCalledOnce();
    expect(onRemove).toHaveBeenCalledOnce();
    expect(onAddEffect).toHaveBeenCalledWith("track-1");
    await act(async () => root.unmount());
    container.remove();
  });

  it("allows effects to be inserted on the master and disables the chain while busy", async () => {
    const container = document.createElement("div");
    const root = createRoot(container);
    const effect = { id: "eq-1", plugin_id: { backend: "built_in" as const, id: "float.eq" }, stable_slot_id: "eq",
      params: {}, state_ref: null, latency_samples: 0, enabled: true };
    const onAddEffect = vi.fn();
    const onOpenEditor = vi.fn();
    const onToggleEnabled = vi.fn();
    const onRemove = vi.fn();
    const onReorder = vi.fn();
    const pluginActions = { openingEditorId: null, getDisplayName: (item: EffectInstance) => item.plugin_id.id,
      isInstrument: () => false, onOpenEditor, onToggleEnabled, onRemove, onReorder, onAddEffect };
    await act(async () => root.render(<ContextInspector selection={{ kind: "track", track: makeTrack({ kind: "master", effects: [effect] }) }}
      sampleRate={48000} busy={false} onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}}
      pluginActions={pluginActions} />));
    expect(container.querySelector(".ci-add-effect")).not.toBeNull();
    await act(async () => container.querySelector<HTMLButtonElement>(".ci-add-effect")!.click());
    expect(onAddEffect).toHaveBeenCalledWith("track-1");
    await act(async () => root.render(<ContextInspector selection={{ kind: "track", track: makeTrack({ kind: "master", effects: [effect] }) }}
      sampleRate={48000} busy onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}}
      pluginActions={pluginActions} />));
    expect(container.querySelector<HTMLButtonElement>(".ci-add-effect")?.disabled).toBe(true);
    expect(container.querySelector<HTMLButtonElement>(".device-power")?.disabled).toBe(true);
    expect(container.querySelector<HTMLButtonElement>(".device-card-body")?.disabled).toBe(true);
    expect(container.querySelector<HTMLButtonElement>(".device-remove")?.disabled).toBe(true);
    await act(async () => root.unmount());
    container.remove();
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
        
      />,
    );
    // English locale: "2 effects"
    expect(html).toContain("2");
    expect(html).toContain("effects");
  });
});

describe("ContextInspector – clip selection state", () => {
  it("keeps the parent track as the inspector focus when a clip is selected", () => {
    const track = makeTrack({ name: "Drums", gain_db: -6 });
    const html = renderToString(
      <ContextInspector
        selection={{ kind: "clip", track, clip: makeClip({ gain_db: -3 }) }}
        sampleRate={48000}
        busy={false}
        onApplyBatch={() => {}}
        onOpenPartner={() => {}}
        onShowDeviceChain={() => {}}
      />,
    );
    expect(html).toContain("ci-track-panel");
    expect(html).toContain("track-channel-controls-inspector");
    expect(html).toContain("Drums");
    expect(html).not.toContain("ci-clip-panel");
    expect(html).not.toContain("-3.0 dB");
  });
});
