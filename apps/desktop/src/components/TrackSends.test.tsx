// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TrackSends, sendCreationError, formatBusChannels, isPortAvailable, sendRouteKey } from "./TrackSends";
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
  it("builds distinct draft keys for sends that share tracks but use different ports", () => {
    const main = sendRouteKey("source", "destination", null, null);
    const sidechain = sendRouteKey("source", "destination", { instance: "fx-a", bus: 0 }, { instance: "fx-b", bus: 1 });
    expect(main).not.toBe(sidechain);
    expect(sendRouteKey("source", "destination", { instance: "fx-a", bus: 0 }, null))
      .not.toBe(sendRouteKey("source", "destination", { instance: "fx-a", bus: 1 }, null));
  });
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

  async function renderTrackSends(props: Partial<React.ComponentProps<typeof TrackSends>> = {}, language: "en" | "ja" = "en") {
    const defaultProps: React.ComponentProps<typeof TrackSends> = {
      variant: "device",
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
        <I18nProvider initialLanguage={language}>
          <TrackSends {...defaultProps} />
        </I18nProvider>,
      );
    });
  }

  describe("formatBusChannels & isPortAvailable helpers", () => {
    it("formats channels correctly", () => {
      const mockT = (key: string, params?: Record<string, string | number>) => {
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
      expect(enableButton.title).toBe("On");
      expect(enableButton.querySelector("svg")).not.toBeNull();
      expect(enableButton.getAttribute("aria-label")).toBe("Enable send");
      expect(enableButton.getAttribute("aria-pressed")).toBe("true");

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
      const toggle = container.querySelector<HTMLButtonElement>("button.send-dest-name")!;
      expect(toggle.getAttribute("aria-expanded")).toBe("false");
      await act(async () => toggle.click());
      expect(toggle.getAttribute("aria-expanded")).toBe("true");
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
    it("disables inactive and unsupported bus widths in every selector", async () => {
      const layouts = mockLayouts.map((layout) => ({
        ...layout,
        inputs: layout.inputs.map((bus) => ({ ...bus, active: false })),
        outputs: layout.outputs.map((bus) => ({ ...bus, channels: 6 })),
      }));
      await renderTrackSends({ layouts, sends: [{
        source: audioTrack1.track_id, destination: audioTrack2.track_id,
        gain: 0, enabled: true, pre_fader: false,
        source_output: { instance: "inst-synth-1", bus: 1 },
        destination_input: { instance: "inst-comp-2", bus: 1 },
      }] });
      expect(isPortAvailable({ instance: "inst-synth-1", bus: 1 }, "output", layouts)).toBe(false);
      expect(isPortAvailable({ instance: "inst-comp-2", bus: 1 }, "input", layouts)).toBe(false);
      const options = container.querySelectorAll<HTMLOptionElement>(
        'option[value="inst-synth-1:1"], option[value="inst-comp-2:1"], option[value="plugin:track-audio-2:inst-comp-2:1"]',
      );
      expect(options.length).toBe(3);
      for (const option of options) expect(option.disabled).toBe(true);
      const destination = container.querySelector<HTMLSelectElement>('[aria-label="Destination input"]');
      expect(destination?.querySelector('option[value=""]')).toBeFalsy();
    });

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
      const unavailableItem = container.querySelector(".device-send-item.is-unavailable");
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

  describe("SEND creation regressions", () => {
    const route: SendRoute = {
      source: audioTrack1.track_id, destination: busTrack1.track_id,
      gain: -9, enabled: false, pre_fader: true,
    };

    it("changes just the destination of a send and disables duplicate destinations", async () => {
      const other = { ...busTrack1, track_id: "other", name: "Other" };
      const used = { ...busTrack1, track_id: "used", name: "Used" };
      const onUpdateSendRoute = vi.fn();
      await renderTrackSends({ tracks: [audioTrack1, busTrack1, other, used],
        sends: [route, { ...route, destination: used.track_id }], onUpdateSendRoute });
      const select = container.querySelector<HTMLSelectElement>(".send-bus-route")!;
      expect(select.querySelector<HTMLOptionElement>('option[value="used"]')?.disabled).toBe(true);
      await act(async () => {
        select.value = other.track_id;
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(onUpdateSendRoute).toHaveBeenCalledExactlyOnceWith(route, undefined, null, other.track_id);
    });

    async function choose(value: string) {
      const select = container.querySelector<HTMLSelectElement>(".add-send-select")!;
      await act(async () => {
        select.value = value;
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
    }

    it("preserves prefixed track and instance IDs when adding a plugin sidechain", async () => {
      const onAddSend = vi.fn();
      const destination = { ...audioTrack2, track_id: "t:destination" };
      const layouts = [{ ...mockLayouts[1], track_id: destination.track_id, instance_id: "instance:compressor" }];
      await renderTrackSends({ tracks: [audioTrack1, destination], layouts, onAddSend });
      await choose("plugin:t:destination:instance:compressor:1");
      expect(onAddSend).toHaveBeenCalledWith(audioTrack1.track_id, "t:destination",
        { instance: "instance:compressor", bus: 1 }, null);
    });

    it("offers bus creation with no existing buses or plugin inputs", async () => {
      const onCreateBusSend = vi.fn().mockResolvedValue(true);
      await renderTrackSends({ tracks: [audioTrack1], layouts: [], onCreateBusSend });
      const button = container.querySelector<HTMLButtonElement>(".send-create-bus");
      expect(button).not.toBeNull();
      await act(async () => button!.click());
      expect(onCreateBusSend).toHaveBeenCalledWith(audioTrack1.track_id);
    });

    it("rejects duplicate track pairs without resetting their gain, ports, or enabled state", async () => {
      const onAddSend = vi.fn();
      await renderTrackSends({ sends: [route], onAddSend });
      await choose(busTrack1.track_id);
      expect(onAddSend).not.toHaveBeenCalled();
      expect(container.querySelector('[role="alert"]')?.textContent).toContain("already");
    });

    it("rejects cycles including disabled routes and surfaces the reason", async () => {
      const onAddSend = vi.fn();
      const source = { ...audioTrack1, kind: "bus" as const };
      await renderTrackSends({ track: source, tracks: [source, busTrack1],
        sends: [{ ...route, source: busTrack1.track_id, destination: source.track_id }], onAddSend });
      await choose(busTrack1.track_id);
      expect(onAddSend).not.toHaveBeenCalled();
      expect(container.querySelector('[role="alert"]')?.textContent).toContain("cycle");
    });

    it("surfaces a rejected commit and allows retry", async () => {
      const onAddSend = vi.fn().mockResolvedValueOnce(false).mockResolvedValueOnce(true);
      await renderTrackSends({ onAddSend });
      await choose(busTrack1.track_id);
      expect(container.querySelector('[role="alert"]')?.textContent).toContain("failed");
      await choose(busTrack1.track_id);
      expect(container.querySelector('[role="alert"]')).toBeNull();
      expect(onAddSend).toHaveBeenCalledTimes(2);
    });

    async function clickSend(selector: string) {
      await act(async () => document.querySelector<HTMLButtonElement>(selector)!.click());
    }

    it("offers only actual destinations and keeps the source port on reassignment", async () => {
      const other = { ...busTrack1, track_id: "other", name: "Echo" };
      const used = { ...busTrack1, track_id: "used", name: "Used" };
      const send = { ...route, source_output: { instance: "inst-synth-1", bus: 1 } };
      const onUpdateSendRoute = vi.fn(), onCommitGain = vi.fn();
      await renderTrackSends({ variant: "mixer", track: { ...audioTrack1, gain_db: -7.5 },
        tracks: [audioTrack1, busTrack1, other, used], sends: [send, { ...route, destination: used.track_id }],
        onUpdateSendRoute, onCommitGain }, "ja");
      expect(container.querySelector(".mixer-send-label")?.textContent).toBe("バス 1");
      await clickSend(".send-path");
      expect(document.activeElement?.getAttribute("type")).toBe("search");
      expect(document.querySelector(".send-menu")?.textContent).not.toContain("ポストパン");
      await clickSend(".send-menu-copy");
      expect(onCommitGain).toHaveBeenCalledExactlyOnceWith(send.source, send.destination, -7.5, false, true, send.source_output, undefined);
      await clickSend(".send-path");
      await clickSend(".send-menu-buses");
      const choices = document.querySelectorAll<HTMLButtonElement>(".send-menu-branch button.send-choice");
      expect(choices).toHaveLength(3);
      expect(choices[0].getAttribute("aria-current")).toBe("true");
      expect(choices[2].disabled).toBe(true);
      await act(async () => choices[1].click());
      expect(onUpdateSendRoute).toHaveBeenCalledExactlyOnceWith(send, undefined, null, other.track_id);
    });

    it("searches for plugin inputs when adding and keeps the full port identity", async () => {
      const onAddSend = vi.fn();
      await renderTrackSends({ variant: "mixer", sends: [route], onAddSend });
      await clickSend(".send-menu-add");
      expect(document.querySelector<HTMLButtonElement>(".send-choice")?.disabled).toBe(true);
      const search = document.querySelector<HTMLInputElement>(".send-menu input")!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(search, "SIDEchain");
        search.dispatchEvent(new Event("input", { bubbles: true }));
      });
      expect(document.querySelectorAll(".send-choice")).toHaveLength(1);
      await clickSend(".send-choice");
      expect(onAddSend).toHaveBeenCalledExactlyOnceWith(route.source, audioTrack2.track_id, { instance: "inst-comp-2", bus: 1 }, null);
    });

    it("keeps the send identity for power, numeric level and route actions", async () => {
      const onToggleEnabled = vi.fn(), onCommitGain = vi.fn();
      await renderTrackSends({ variant: "mixer", sends: [route], onToggleEnabled, onCommitGain });
      await act(async () => container.querySelector<HTMLButtonElement>(".send-power")!.click());
      expect(onToggleEnabled).toHaveBeenCalledWith(route);
      const dial = container.querySelector<HTMLInputElement>(".mixer-send-row input[type=range]")!;
      await act(async () => dial.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })));
      const input = container.querySelector<HTMLInputElement>(".send-db-input")!;
      input.value = "-12.3";
      await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" })));
      expect(onCommitGain).toHaveBeenCalledExactlyOnceWith(route.source, route.destination, -12.3, false, true, undefined, undefined);
      await act(async () => container.querySelector<HTMLButtonElement>(".send-path")!.click());
      await act(async () => document.querySelector<HTMLButtonElement>(".send-menu-details")!.click());
      expect(document.querySelector(".send-dialog .send-pre-toggle")).not.toBeNull();
    });

    it("shows each send directly and opens its actions outside clipping ancestors", async () => {
      const onTogglePreFader = vi.fn();
      await renderTrackSends({ variant: "mixer", sends: [route], onTogglePreFader });
      expect(container.querySelector('.send-expand')).toBeNull();
      const trigger = container.querySelector<HTMLInputElement>('input[type="range"]');
      expect(trigger?.getAttribute('aria-valuetext')).toBe('-9.0 dB');
      trigger!.focus();
      await act(async () => trigger!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
      const pre = document.body.querySelector<HTMLButtonElement>('.send-pre-toggle');
      expect(pre).not.toBeNull();
      await act(async () => pre!.click());
      expect(onTogglePreFader).toHaveBeenCalledExactlyOnceWith(route);
      const dialog = document.body.querySelector<HTMLElement>('[role="dialog"]');
      expect(dialog).not.toBeNull();
      expect(container.contains(dialog)).toBe(false);
      expect(dialog!.contains(document.activeElement)).toBe(true);
      await act(async () => dialog!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
      expect(document.body.querySelector('[role="dialog"]')).toBeNull();
      expect(document.activeElement).toBe(trigger);
    });
  });

  describe("Route validation and interaction boundaries", () => {
    it("rejects self, stale destinations, wrong track kinds and plugin ownership", () => {
      const tracks = [audioTrack1, audioTrack2, busTrack1];
      expect(sendCreationError(audioTrack1.track_id, audioTrack1.track_id, tracks, []))
        .toBe("send.selfRoute");
      expect(sendCreationError(audioTrack1.track_id, "missing", tracks, []))
        .toBe("send.invalidRoute");
      expect(sendCreationError(audioTrack1.track_id, audioTrack2.track_id, tracks, []))
        .toBe("send.invalidRoute");
      expect(sendCreationError(audioTrack1.track_id, busTrack1.track_id, tracks, [],
        { instance: "inst-comp-2", bus: 1 }, null, mockLayouts)).toBe("send.invalidRoute");
      expect(sendCreationError(audioTrack1.track_id, audioTrack2.track_id, tracks, [],
        { instance: "inst-comp-2", bus: 1 }, { instance: "inst-synth-1", bus: 1 }, mockLayouts)).toBeNull();
    });

    it("keeps port identity during keyboard gain commit, cancel and delete", async () => {
      const send: SendRoute = { source: audioTrack1.track_id, destination: audioTrack2.track_id,
        gain: -6, enabled: false, pre_fader: true,
        source_output: { instance: "inst-synth-1", bus: 1 }, destination_input: { instance: "inst-comp-2", bus: 1 } };
      const onCommitGain = vi.fn();
      const onCancelGain = vi.fn();
      const onRemoveSend = vi.fn();
      await renderTrackSends({ sends: [send], onCommitGain, onCancelGain, onRemoveSend });
      const gain = container.querySelector<HTMLInputElement>("input.knob")!;
      await act(async () => {
        gain.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
        gain.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowUp", bubbles: true }));
      });
      expect(onCommitGain).toHaveBeenCalledWith(send.source, send.destination, -5.5, false, true,
        send.source_output, send.destination_input);
      await act(async () => {
        gain.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
        gain.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      });
      expect(onCancelGain).toHaveBeenCalledWith(send.source, send.destination, send.source_output, send.destination_input);
      await act(async () => container.querySelector<HTMLButtonElement>(".send-remove-btn")!.click());
      expect(onRemoveSend).toHaveBeenCalledWith(send);
    });

    it("keeps prefixed instance IDs when changing plugin ports", async () => {
      const layouts = mockLayouts.map(layout => ({ ...layout, instance_id: `instance:${layout.instance_id}` }));
      const onUpdateSendRoute = vi.fn();
      const send: SendRoute = { source: audioTrack1.track_id, destination: audioTrack2.track_id,
        gain: 0, enabled: true, pre_fader: false, destination_input: { instance: layouts[1].instance_id, bus: 1 } };
      await renderTrackSends({ sends: [send], layouts, onUpdateSendRoute });
      const selects = container.querySelectorAll<HTMLSelectElement>(".send-port-select");
      await act(async () => {
        selects[0].value = "instance:inst-synth-1:1";
        selects[0].dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(onUpdateSendRoute).toHaveBeenCalledWith(send, { instance: "instance:inst-synth-1", bus: 1 }, undefined);
      await act(async () => {
        selects[1].value = "instance:inst-comp-2:0";
        selects[1].dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(onUpdateSendRoute).toHaveBeenCalledWith(send, undefined, { instance: "instance:inst-comp-2", bus: 0 });
    });

    it("blocks repeated creates while a request is pending and contains callback errors", async () => {
      let reject!: (reason: Error) => void;
      const onCreateBusSend = vi.fn(() => new Promise<boolean>((_, fail) => { reject = fail; }));
      await renderTrackSends({ onCreateBusSend });
      const button = container.querySelector<HTMLButtonElement>(".send-create-bus")!;
      await act(async () => { button.click(); button.click(); });
      expect(onCreateBusSend).toHaveBeenCalledTimes(1);
      expect(button.disabled).toBe(true);
      await act(async () => reject(new Error("private backend details")));
      expect(container.querySelector('[role="alert"]')?.textContent).toContain("failed");
      expect(container.textContent).not.toContain("private backend details");
      expect(button.disabled).toBe(false);
    });

    it("traps Tab and closes Escape from the editor controls, then restores the opener", async () => {
      await renderTrackSends({ variant: "mixer", sends: [{ source: audioTrack1.track_id, destination: busTrack1.track_id, gain: 0, enabled: true, pre_fader: false }] });
      const trigger = container.querySelector<HTMLInputElement>('input[type="range"]')!;
      trigger.focus();
      await act(async () => trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true })));
      const dialog = document.body.querySelector<HTMLElement>('[role="dialog"]')!;
      const last = Array.from(dialog.querySelectorAll<HTMLElement>("button:not(:disabled), select:not(:disabled)")).at(-1)!;
      last.focus();
      await act(async () => last.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true })));
      expect(document.activeElement).toBe(dialog.querySelector("button"));
      await act(async () => last.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
      expect(document.body.querySelector('[role="dialog"]')).toBeNull();
      expect(document.activeElement).toBe(trigger);
    });

    it("uses Japanese labels and localized rejection messages", async () => {
      const send: SendRoute = { source: audioTrack1.track_id, destination: busTrack1.track_id,
        gain: 0, enabled: true, pre_fader: false };
      await renderTrackSends({ sends: [send], onCreateBusSend: vi.fn() }, "ja");
      expect(container.querySelector(".send-create-bus")?.textContent).toBe("バスを作って送信");
      expect(container.querySelector(".send-pre-toggle")?.textContent).toBe("ポスト");
      const select = container.querySelector<HTMLSelectElement>(".add-send-select")!;
      await act(async () => { select.value = busTrack1.track_id; select.dispatchEvent(new Event("change", { bubbles: true })); });
      expect(container.querySelector('[role="alert"]')?.textContent).toContain("既にあります");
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

});
