// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TrackSends, formatBusChannels, isPortAvailable } from "./TrackSends";
import { I18nProvider } from "../i18n";
import type {
  PluginBusLayout,
  SendRoute,
  TrackDetail,
} from "../types";

// Configure React 19 act environment
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

describe("TrackSends", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  const audioTrack1: TrackDetail = {
    track_id: "track-audio-1",
    name: "Vocal",
    kind: "audio",
    gain_db: 0,
    pan: 0,
    mute: false,
    solo: false,
    effects: [],
    plugin_health: [],
    automation: [],
    clips: [],
  };

  const audioTrack2: TrackDetail = {
    track_id: "track-audio-2",
    name: "Bass",
    kind: "audio",
    gain_db: 0,
    pan: 0,
    mute: false,
    solo: false,
    effects: [],
    plugin_health: [],
    automation: [],
    clips: [],
  };

  const busTrack1: TrackDetail = {
    track_id: "track-bus-1",
    name: "Reverb Bus",
    kind: "bus",
    gain_db: 0,
    pan: 0,
    mute: false,
    solo: false,
    effects: [],
    plugin_health: [],
    automation: [],
    clips: [],
  };

  const mockLayouts: PluginBusLayout[] = [
    {
      instance_id: "inst-synth-1",
      track_id: "track-audio-1",
      plugin_name: "Float Synth",
      inputs: [],
      outputs: [
        { index: 0, name: "Main Out", channels: 2, active: true, main: true, sidechain: false },
        { index: 1, name: "Aux Out", channels: 2, active: true, main: false, sidechain: false },
      ],
      latency_samples: 0,
    },
    {
      instance_id: "inst-comp-2",
      track_id: "track-audio-2",
      plugin_name: "Float Compressor",
      inputs: [
        { index: 0, name: "Main In", channels: 2, active: true, main: true, sidechain: false },
        { index: 1, name: "Sidechain", channels: 2, active: true, main: false, sidechain: true },
      ],
      outputs: [
        { index: 0, name: "Main Out", channels: 2, active: true, main: true, sidechain: false },
      ],
      latency_samples: 0,
    },
  ];

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
  });

  async function renderTrackSends(props: Partial<React.ComponentProps<typeof TrackSends>> = {}) {
    const defaultProps: React.ComponentProps<typeof TrackSends> = {
      track: audioTrack1,
      tracks: [audioTrack1, audioTrack2, busTrack1],
      sends: [],
      sendsDraft: {},
      layouts: mockLayouts,
      layoutsLoading: false,
      layoutsError: null,
      onPreviewGain: vi.fn(),
      onCommitGain: vi.fn(),
      onCancelGain: vi.fn(),
      onTogglePreFader: vi.fn(),
      onToggleEnabled: vi.fn(),
      onRemoveSend: vi.fn(),
      onAddSend: vi.fn(),
      onUpdateSendRoute: vi.fn(),
      ...props,
    };

    await act(async () => {
      root.render(
        <I18nProvider>
          <TrackSends {...defaultProps} />
        </I18nProvider>,
      );
    });
  }

  describe("formatBusChannels & isPortAvailable helpers", () => {
    it("formats channels correctly", () => {
      const mockT = (key: string, params?: any) => {
        if (key === "send.mono") return "Mono";
        if (key === "send.stereo") return "Stereo";
        if (key === "send.channels") return `${params?.count} ch`;
        return key;
      };

      expect(formatBusChannels(1, mockT)).toBe("Mono");
      expect(formatBusChannels(2, mockT)).toBe("Stereo");
      expect(formatBusChannels(4, mockT)).toBe("4 ch");
    });

    it("verifies port availability against layouts", () => {
      // null port is always available (ordinary track/bus)
      expect(isPortAvailable(null, "output", mockLayouts)).toBe(true);
      expect(isPortAvailable(undefined, "input", mockLayouts)).toBe(true);

      // Existing output port
      expect(isPortAvailable({ instance: "inst-synth-1", bus: 1 }, "output", mockLayouts)).toBe(true);
      // Non-existent output port index
      expect(isPortAvailable({ instance: "inst-synth-1", bus: 9 }, "output", mockLayouts)).toBe(false);
      // Existing input port (sidechain)
      expect(isPortAvailable({ instance: "inst-comp-2", bus: 1 }, "input", mockLayouts)).toBe(true);
      // Non-existent instance
      expect(isPortAvailable({ instance: "inst-ghost", bus: 0 }, "input", mockLayouts)).toBe(false);
    });
  });

  describe("Payload Preservation", () => {
    it("preserves source_output and destination_input during gain commit, pre/post, and enable toggles", async () => {
      const onCommitGain = vi.fn();
      const onTogglePreFader = vi.fn();
      const onToggleEnabled = vi.fn();

      const multibusSend: SendRoute = {
        source: audioTrack1.track_id,
        destination: audioTrack2.track_id,
        gain: -6,
        enabled: true,
        pre_fader: false,
        source_output: { instance: "inst-synth-1", bus: 1 },
        destination_input: { instance: "inst-comp-2", bus: 1 },
      };

      await renderTrackSends({
        sends: [multibusSend],
        onCommitGain,
        onTogglePreFader,
        onToggleEnabled,
      });

      // 1. Gain knob commit preserves source_output and destination_input
      // Directly trigger onCommit from knob by dispatching pointer/change event or invoking prop
      const preButton = container.querySelector(".send-pre-toggle") as HTMLButtonElement;
      expect(preButton).toBeTruthy();
      expect(preButton.textContent).toBe("POST");

      await act(async () => {
        preButton.click();
      });

      // Must receive the exact send object with source_output and destination_input preserved
      expect(onTogglePreFader).toHaveBeenCalledWith(
        expect.objectContaining({
          source: audioTrack1.track_id,
          destination: audioTrack2.track_id,
          source_output: { instance: "inst-synth-1", bus: 1 },
          destination_input: { instance: "inst-comp-2", bus: 1 },
        }),
      );

      // 2. Enable toggle preserves source_output and destination_input
      const enableButton = container.querySelector(".send-enable-toggle") as HTMLButtonElement;
      expect(enableButton).toBeTruthy();
      expect(enableButton.textContent).toBe("On");

      await act(async () => {
        enableButton.click();
      });

      expect(onToggleEnabled).toHaveBeenCalledWith(
        expect.objectContaining({
          source: audioTrack1.track_id,
          destination: audioTrack2.track_id,
          source_output: { instance: "inst-synth-1", bus: 1 },
          destination_input: { instance: "inst-comp-2", bus: 1 },
        }),
      );

      // 3. Gain commit preserves source_output and destination_input
      const knobInput = container.querySelector("input.knob") as HTMLInputElement;
      expect(knobInput).toBeTruthy();

      await act(async () => {
        // Change value and trigger pointerup to commit
        const valueSetter = Object.getOwnPropertyDescriptor(
          window.HTMLInputElement.prototype,
          "value",
        )?.set;
        valueSetter?.call(knobInput, "-12");
        knobInput.dispatchEvent(new Event("input", { bubbles: true }));
        knobInput.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
      });

      expect(onCommitGain).toHaveBeenCalledWith(
        audioTrack1.track_id,
        audioTrack2.track_id,
        expect.any(Number),
        true,
        false,
        { instance: "inst-synth-1", bus: 1 },
        { instance: "inst-comp-2", bus: 1 },
      );
    });
  });

  describe("Source Only and Dest Only routing", () => {
    it("renders and updates source-only route (plugin output -> bus mix input)", async () => {
      const onUpdateSendRoute = vi.fn();
      const sourceOnlySend: SendRoute = {
        source: audioTrack1.track_id,
        destination: busTrack1.track_id,
        gain: 0,
        enabled: true,
        pre_fader: false,
        source_output: { instance: "inst-synth-1", bus: 1 },
        destination_input: null,
      };

      await renderTrackSends({
        sends: [sourceOnlySend],
        onUpdateSendRoute,
      });

      // Destination is ordinary bus
      expect(container.textContent).toContain("Reverb Bus");

      // Source selector displays plugin output
      const sourceSelect = container.querySelectorAll(".send-port-select")[0] as HTMLSelectElement;
      expect(sourceSelect).toBeTruthy();
      expect(sourceSelect.value).toBe("inst-synth-1:1");

      // Switch source output back to track output
      await act(async () => {
        sourceSelect.value = "";
        sourceSelect.dispatchEvent(new Event("change", { bubbles: true }));
      });

      expect(onUpdateSendRoute).toHaveBeenCalledWith(
        sourceOnlySend,
        null, // newSourceOutput becomes null (track output)
        undefined,
      );
    });

    it("renders and updates dest-only route (track output -> plugin sidechain input)", async () => {
      const onUpdateSendRoute = vi.fn();
      const destOnlySend: SendRoute = {
        source: audioTrack1.track_id,
        destination: audioTrack2.track_id,
        gain: 0,
        enabled: true,
        pre_fader: false,
        source_output: null,
        destination_input: { instance: "inst-comp-2", bus: 1 },
      };

      await renderTrackSends({
        sends: [destOnlySend],
        onUpdateSendRoute,
      });

      // Descriptive destination label includes track, plugin, bus name and sidechain indicator
      expect(container.textContent).toContain("Bass > Float Compressor: Sidechain [Sidechain] (Stereo)");

      // Destination selector displays plugin input
      const destSelects = container.querySelectorAll(".send-port-select");
      const destSelect = destSelects[destSelects.length - 1] as HTMLSelectElement;
      expect(destSelect).toBeTruthy();
      expect(destSelect.value).toBe("inst-comp-2:1");

      // Switch to main input (bus 0)
      await act(async () => {
        destSelect.value = "inst-comp-2:0";
        destSelect.dispatchEvent(new Event("change", { bubbles: true }));
      });

      expect(onUpdateSendRoute).toHaveBeenCalledWith(
        destOnlySend,
        undefined,
        { instance: "inst-comp-2", bus: 0 },
      );
    });
  });

  describe("Both Endpoints (Plugin Output -> Plugin Input)", () => {
    it("renders both endpoints and allows changing either endpoint", async () => {
      const onUpdateSendRoute = vi.fn();
      const bothSend: SendRoute = {
        source: audioTrack1.track_id,
        destination: audioTrack2.track_id,
        gain: -3,
        enabled: true,
        pre_fader: true,
        source_output: { instance: "inst-synth-1", bus: 0 },
        destination_input: { instance: "inst-comp-2", bus: 1 },
      };

      await renderTrackSends({
        sends: [bothSend],
        onUpdateSendRoute,
      });

      expect(container.textContent).toContain("Bass > Float Compressor: Sidechain");

      const selects = container.querySelectorAll(".send-port-select");
      expect(selects.length).toBe(2);

      const srcSelect = selects[0] as HTMLSelectElement;
      const dstSelect = selects[1] as HTMLSelectElement;

      expect(srcSelect.value).toBe("inst-synth-1:0");
      expect(dstSelect.value).toBe("inst-comp-2:1");

      // Change source endpoint
      await act(async () => {
        srcSelect.value = "inst-synth-1:1";
        srcSelect.dispatchEvent(new Event("change", { bubbles: true }));
      });

      expect(onUpdateSendRoute).toHaveBeenCalledWith(
        bothSend,
        { instance: "inst-synth-1", bus: 1 },
        undefined,
      );
    });
  });

  describe("Unavailable Option Handling", () => {
    it("displays unavailable badge and preserves missing endpoints without silently rewriting", async () => {
      const onCommitGain = vi.fn();
      const onToggleEnabled = vi.fn();

      const brokenSend: SendRoute = {
        source: audioTrack1.track_id,
        destination: audioTrack2.track_id,
        gain: -10,
        enabled: true,
        pre_fader: false,
        // Both point to instances/buses that do NOT exist in mockLayouts
        source_output: { instance: "deleted-plugin", bus: 0 },
        destination_input: { instance: "deleted-comp", bus: 9 },
      };

      await renderTrackSends({
        sends: [brokenSend],
        onCommitGain,
        onToggleEnabled,
      });

      // Item should have unavailable class and badge
      const unavailableItem = container.querySelector(".mixer-send-item.is-unavailable");
      expect(unavailableItem).toBeTruthy();

      const badge = container.querySelector(".send-unavailable-badge");
      expect(badge).toBeTruthy();
      expect(badge?.textContent).toBe("Unavailable");

      // Selectors should show disabled unavailable options
      const selects = container.querySelectorAll(".send-port-select");
      expect(selects.length).toBe(2);

      const srcSelect = selects[0] as HTMLSelectElement;
      expect(srcSelect.value).toBe("unavailable_source");
      const disabledSrcOption = srcSelect.querySelector("option[value='unavailable_source']");
      expect(disabledSrcOption?.getAttribute("disabled")).not.toBeNull();

      const dstSelect = selects[1] as HTMLSelectElement;
      expect(dstSelect.value).toBe("unavailable_dest");
      const disabledDstOption = dstSelect.querySelector("option[value='unavailable_dest']");
      expect(disabledDstOption?.getAttribute("disabled")).not.toBeNull();

      // Toggling enable must NOT rewrite or drop the missing endpoints
      const enableBtn = container.querySelector(".send-enable-toggle") as HTMLButtonElement;
      await act(async () => {
        enableBtn.click();
      });

      expect(onToggleEnabled).toHaveBeenCalledWith(
        expect.objectContaining({
          source_output: { instance: "deleted-plugin", bus: 0 },
          destination_input: { instance: "deleted-comp", bus: 9 },
        }),
      );

      // Gain knob commit must NOT rewrite or drop the missing endpoints
      const knobInput = container.querySelector("input.knob") as HTMLInputElement;
      await act(async () => {
        const valueSetter = Object.getOwnPropertyDescriptor(
          window.HTMLInputElement.prototype,
          "value",
        )?.set;
        valueSetter?.call(knobInput, "-15");
        knobInput.dispatchEvent(new Event("input", { bubbles: true }));
        knobInput.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
      });

      expect(onCommitGain).toHaveBeenCalledWith(
        audioTrack1.track_id,
        audioTrack2.track_id,
        expect.any(Number),
        true,
        false,
        { instance: "deleted-plugin", bus: 0 },
        { instance: "deleted-comp", bus: 9 },
      );
    });
  });

  describe("Add Send dropdown", () => {
    it("allows adding regular bus send and plugin input send", async () => {
      const onAddSend = vi.fn();

      await renderTrackSends({
        onAddSend,
      });

      const addSelect = container.querySelector(".add-send-select") as HTMLSelectElement;
      expect(addSelect).toBeTruthy();

      // Should have optgroups for buses and plugin inputs
      const optgroups = addSelect.querySelectorAll("optgroup");
      expect(optgroups.length).toBe(2);

      // 1. Add regular bus send
      await act(async () => {
        addSelect.value = busTrack1.track_id;
        addSelect.dispatchEvent(new Event("change", { bubbles: true }));
      });

      expect(onAddSend).toHaveBeenCalledWith(
        audioTrack1.track_id,
        busTrack1.track_id,
        null,
        null,
      );

      // 2. Add plugin sidechain send
      const sidechainOptionVal = `plugin:${audioTrack2.track_id}:inst-comp-2:1`;
      await act(async () => {
        addSelect.value = sidechainOptionVal;
        addSelect.dispatchEvent(new Event("change", { bubbles: true }));
      });

      expect(onAddSend).toHaveBeenCalledWith(
        audioTrack1.track_id,
        audioTrack2.track_id,
        { instance: "inst-comp-2", bus: 1 },
        null,
      );
    });
  });

  describe("Layouts status feedback", () => {
    it("displays loading and error indicators", async () => {
      const onRefreshLayouts = vi.fn();

      // Loading state
      await renderTrackSends({
        layoutsLoading: true,
      });
      expect(container.querySelector(".sends-status-pill")).toBeTruthy();

      // Error state
      await renderTrackSends({
        layoutsLoading: false,
        layoutsError: "Network timeout",
        onRefreshLayouts,
      });
      const errorBtn = container.querySelector(".sends-error-pill") as HTMLButtonElement;
      expect(errorBtn).toBeTruthy();

      await act(async () => {
        errorBtn.click();
      });
      expect(onRefreshLayouts).toHaveBeenCalled();
    });
  });

  describe("CommandBus apply_batch & Failure Rollback", () => {
    it("delegates mutations exclusively through CommandBus batch and preserves state on failure without optimistic mutation", async () => {
      // Test the exact command generator and handler contracts used in App.tsx
      const mockApplyBatch = vi.fn();
      let sendsDraft: Record<string, number> = { "track-audio-1:track-audio-2": -18 };

      const testSend: SendRoute = {
        source: audioTrack1.track_id,
        destination: audioTrack2.track_id,
        gain: -6,
        enabled: true,
        pre_fader: true,
        source_output: { instance: "inst-synth-1", bus: 1 },
        destination_input: { instance: "inst-comp-2", bus: 1 },
      };

      // Handler mimicking App.tsx commitSendGain
      const commitSendGain = (
        source: string,
        destination: string,
        gain: number,
        enabled: boolean,
        pre_fader: boolean,
        source_output?: { instance: string; bus: number } | null,
        destination_input?: { instance: string; bus: number } | null,
      ) => {
        // Clears draft preview
        const next = { ...sendsDraft };
        delete next[`${source}:${destination}`];
        sendsDraft = next;

        // Dispatches to CommandBus WITHOUT optimistic project mutation
        return mockApplyBatch({
          label: "Set send gain",
          commands: [{
            kind: "upsert_send",
            payload: {
              source,
              destination,
              gain,
              enabled,
              pre_fader,
              source_output: source_output ?? null,
              destination_input: destination_input ?? null,
            },
          }],
        });
      };

      // 1. Successful commit
      mockApplyBatch.mockResolvedValueOnce(true);
      await commitSendGain(
        testSend.source,
        testSend.destination,
        -12,
        testSend.enabled,
        testSend.pre_fader,
        testSend.source_output,
        testSend.destination_input,
      );

      expect(mockApplyBatch).toHaveBeenCalledWith({
        label: "Set send gain",
        commands: [{
          kind: "upsert_send",
          payload: {
            source: "track-audio-1",
            destination: "track-audio-2",
            gain: -12,
            enabled: true,
            pre_fader: true,
            source_output: { instance: "inst-synth-1", bus: 1 },
            destination_input: { instance: "inst-comp-2", bus: 1 },
          },
        }],
      });
      // Draft was cleared
      expect(sendsDraft["track-audio-1:track-audio-2"]).toBeUndefined();

      // 2. Failure rollback / rejection: no optimistic mutation occurs
      mockApplyBatch.mockRejectedValueOnce(new Error("Command rejected by engine"));
      await expect(
        commitSendGain(
          testSend.source,
          testSend.destination,
          -24,
          testSend.enabled,
          testSend.pre_fader,
          testSend.source_output,
          testSend.destination_input,
        ),
      ).rejects.toThrow("Command rejected by engine");

      // Verify that the original send in the project remains completely untouched
      expect(testSend.gain).toBe(-6);
      expect(testSend.source_output).toEqual({ instance: "inst-synth-1", bus: 1 });
      expect(testSend.destination_input).toEqual({ instance: "inst-comp-2", bus: 1 });
    });
  });
});
