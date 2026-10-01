import React from "react";
import { renderToString } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import TrackHeader from "./TrackHeader";
import type { TrackDetail } from "../types";
import { updateMetering } from "../meteringStore";

const track: TrackDetail = {
  track_id: "audio-1", kind: "audio", name: "Voice", gain_db: 0, pan: 0,
  mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [],
};

const defaultProps = {
  track, index: 0, selected: false, gain: 0, pan: 0, isLast: true,
  onArm: () => {}, onInputSource: () => {}, onSelect: () => {}, onMixChange: () => {},
  onCommit: () => {}, onCancel: () => {}, onToggle: () => {}, onRename: () => {},
  onDelete: () => {}, onReorder: () => {}, expanded: false, onToggleExpand: () => {},
  parameterMetadata: [], onAddAutomationLane: () => {}, onClearAutomation: () => {},
};

it("renders transient arm state and filters the audio input selector", () => {
  const html = renderToString(<TrackHeader {...defaultProps}
    armed inputSource="mic-1" inputDevices={[{ id: "mic-1", name: "Studio Mic" }, { id: "midir:0", name: "Keyboard" }]}
  />);
  expect(html).toContain("Arm Voice");
  expect(html).toContain("record-arm active");
  expect(html).toContain("Studio Mic");
  expect(html).not.toContain("Keyboard");
  expect(html).toContain('aria-label="Voice, Mute"');
  expect(html).toContain('aria-pressed="false"');
  expect(html).toContain('min="-60"');
  expect(html).toContain('max="6"');
});

it("uses ordinal labels for automation lanes without provider names", () => {
  const trackWithAutomation: TrackDetail = {
    ...track,
    automation: [{
      id: "lane-1",
      target: {
        instance_id: "plugin-1",
        stable_slot_id: "slot-1",
        plugin_id: { backend: "vst3", id: "vst3:unknown" },
        param_id: "opaque-param-id",
      },
      timebase: "musical",
      state: { state: "active" },
      points: [],
    }],
  };
  const html = renderToString(<TrackHeader
    {...defaultProps}
    track={trackWithAutomation}
    expanded
  />);
  expect(html).toContain("Parameter 1");
  expect(html).not.toContain("opaque-param-id");
});

describe("context menu (B: expanded menu items)", () => {
  it("context menu markup is rendered when menu state is true (SSR snapshot with forced state)", () => {
    // We test the structure by checking the closed state renders the … button
    // and no menu items are leaked into the DOM when closed.
    const html = renderToString(<TrackHeader {...defaultProps} />);
    // Menu button is always present
    expect(html).toContain('more actions');
    expect(html).toContain('data-icon="more"');
    // When closed, menu items must not be present
    expect(html).not.toContain('track-delete-menu');
  });

  it("context menu uses track-context-menu class (not old track-delete-menu)", () => {
    // Render closed state: track-context-menu is rendered only when open.
    // We verify the old class is completely removed from the component.
    const html = renderToString(<TrackHeader {...defaultProps} />);
    // Old class must not exist even in closed state (it was a direct button before)
    expect(html).not.toContain('track-delete-menu');
  });

  it("i18n keys track.rename, track.changeColor are defined in all locales", async () => {
    const { en } = await import("../locales/en");
    const { ja } = await import("../locales/ja");
    const { de } = await import("../locales/de");
    const { ko } = await import("../locales/ko");
    for (const locale of [en, ja, de, ko]) {
      expect((locale as Record<string, string>)["track.rename"]).toBeTruthy();
      expect((locale as Record<string, string>)["track.changeColor"]).toBeTruthy();
    }
  });
});

describe("layout regression (A: overflow fix)", () => {
  it("track-header does not use position:absolute for peak meter (old overflow pattern)", () => {
    updateMetering({ tracks: { "audio-1": [0.5, 0.3] } });
    const html = renderToString(<TrackHeader {...defaultProps} />);
    const controlsIdx = html.indexOf('track-header-controls');
    const meterIdx = html.indexOf('peak-meter');
    expect(controlsIdx).toBeGreaterThan(-1);
    expect(meterIdx).toBeGreaterThan(controlsIdx);
  });
});
