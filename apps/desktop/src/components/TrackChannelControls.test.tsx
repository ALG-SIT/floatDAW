// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AutomationLane, TrackDetail } from "../types";
import { I18nProvider } from "../i18n";
import { resetMeteringForTest, updateMetering } from "../meteringStore";
import { TrackChannelControls, type TrackChannelControlsProps } from "./TrackChannelControls";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

describe("TrackChannelControls", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  const track: TrackDetail = {
    track_id: "track-controls",
    name: "Audio 1",
    kind: "audio",
    gain_db: -3,
    pan: 0.25,
    mute: false,
    solo: true,
    effects: [],
    plugin_health: [],
    automation: [],
    clips: [],
  };

  beforeEach(() => {
    resetMeteringForTest();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    resetMeteringForTest();
  });

  function render(overrides: Partial<TrackChannelControlsProps> = {}) {
    const props: TrackChannelControlsProps = {
      track,
      variant: "compact",
      gain: track.gain_db,
      pan: track.pan,
      mute: track.mute,
      solo: track.solo,
      meter: false,
      busy: false,
      onPreviewGain: vi.fn(),
      onCommitGain: vi.fn(),
      onCancelGain: vi.fn(),
      onPreviewPan: vi.fn(),
      onCommitPan: vi.fn(),
      onCancelPan: vi.fn(),
      onToggleMute: vi.fn(),
      onToggleSolo: vi.fn(),
      ...overrides,
    };
    act(() => root.render(<I18nProvider initialLanguage="en"><TrackChannelControls {...props} /></I18nProvider>));
    return props;
  }

  it("renders the shared fader and pan control with variant geometry", () => {
    render();
    expect(container.querySelector(".track-channel-controls-compact")).not.toBeNull();
    const readout = container.querySelector(".fader-value")!;
    const fader = container.querySelector('.fader-travel[role="slider"]')!;
    expect(readout.compareDocumentPosition(fader) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(container.querySelector('input[aria-label="Pan"]')).not.toBeNull();
    expect(container.querySelector(".peak-meter")).toBeNull();
    expect(container.querySelector(".channel-buttons")?.previousElementSibling?.className).toBe("channel-fader");
  });

  it("keeps sub-scale gains distinct from silence and reports the louder output channel", () => {
    const props = render({ gain: -75.3, meter: true });
    expect(container.querySelector(".fader-value")?.textContent).toBe("-75.3 dB");
    expect(container.querySelector(".strip-peak")?.textContent).toBe("—");
    act(() => updateMetering({ tracks: { [track.track_id]: [0.1, 0.5] } }));
    expect(container.querySelector(".strip-peak")?.textContent).toBe("-6.0");
    act(() => updateMetering({ tracks: { [track.track_id]: [0, 0] } }));
    expect(container.querySelector(".strip-peak")?.textContent).toBe("−∞");
    expect(props.onCommitGain).not.toHaveBeenCalled();
    render({ gain: -90 });
    expect(container.querySelector(".fader-value")?.textContent).toBe("−∞ dB");
  });

  it("stacks inspector controls with a visible pan label", () => {
    render({ variant: "inspector" });
    const controls = container.querySelector(".track-channel-controls-inspector")!;
    expect([...controls.children].map(child => child.className)).toEqual(["channel-pan", "channel-fader", "channel-buttons"]);
    expect(controls.querySelector(".channel-pan-label")?.textContent).toBe("Pan");
    expect(controls.querySelector(".channel-pan .knob-value")?.textContent).toBe("R25");
  });

  it("does not substitute curve or meter values for the Mixer live gain", () => {
    const lane: AutomationLane = {
      id: "volume", target: { kind: "track_fader", track: track.track_id },
      timebase: "musical", state: { state: "active" },
      points: [{ at: { type: "musical", start: 0 }, value: -12 }],
    };
    const automatedTrack = { ...track, automation: [lane] };
    updateMetering({ tracks: { [track.track_id]: [0.25, 0.5] } });
    const fader = () => container.querySelector(".fader-travel");
    const readout = () => container.querySelector(".fader-value");
    const live = () => container.querySelector(".mixer-live-gain");
    render({ track: automatedTrack });
    expect(fader()?.getAttribute("aria-label")).toBe("Base");
    expect(live()).toBeNull();

    render({ track: automatedTrack, mixerPlaying: true, meter: true });
    expect(readout()?.textContent).toBe("-3.0 dB");
    expect(fader()?.getAttribute("aria-valuenow")).toBe("-3");
    expect(live()?.textContent).toBe("Live —");
    expect(container.querySelector(".peak-meter")).not.toBeNull();

    for (const ignored of [
      { ...lane, state: { state: "suspended_by_user" } } as const,
      { ...lane, points: [] },
      { ...lane, target: { kind: "track_pan", track: track.track_id } } as const,
    ]) {
      render({ track: { ...track, automation: [ignored] }, mixerPlaying: true });
      expect(fader()?.getAttribute("aria-label")).toBe("Gain");
      expect(live()).toBeNull();
    }
  });

  it("uses the real track meter and dispatches mute/solo actions", () => {
    const onToggleMute = vi.fn();
    const onToggleSolo = vi.fn();
    updateMetering({ tracks: { [track.track_id]: [0.25, 0.5] } });
    render({ meter: true, onToggleMute, onToggleSolo });
    act(() => {
      (container.querySelector(".channel-buttons button") as HTMLButtonElement).click();
      (container.querySelectorAll(".channel-buttons button")[1] as HTMLButtonElement).click();
    });
    expect(onToggleMute).toHaveBeenCalledTimes(1);
    expect(onToggleSolo).toHaveBeenCalledTimes(1);
    expect(container.querySelector(".peak-meter")).not.toBeNull();
  });

  it("keeps continuous controls usable while busy and disables mute/solo", () => {
    render({ busy: true });
    expect((container.querySelector('input[aria-label="Pan"]') as HTMLInputElement).disabled).toBe(false);
    expect(container.querySelector(".channel-fader")?.hasAttribute("inert")).toBe(false);
    expect([...container.querySelectorAll<HTMLButtonElement>(".channel-buttons button")].every(button => button.disabled)).toBe(true);
  });
});
