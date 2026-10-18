import { describe, expect, it } from "vitest";
import { renderToString } from "react-dom/server";
import Timeline, { timelineContentHeight } from "./Timeline";
import type { ClipDetail, TrackDetail } from "./types";

function clip(clipId: string, start: number, len: number): ClipDetail {
  return {
    clip_id: clipId,
    placement: { type: "absolute", start },
    extent: { type: "samples", len },
    content: { type: "audio", value: { media_id: "media", source_start: start, source_len: len, stretch: { type: "none" } } },
    fades: { fade_in: null, fade_out: null },
    gain_db: 0,
  };
}

describe("Timeline split rendering", () => {
  it("renders both adjacent regions returned after a split", () => {
    const track: TrackDetail = {
      track_id: "track", kind: "audio", name: "Audio", gain_db: 0, pan: 0,
      mute: false, solo: false, effects: [], plugin_health: [], automation: [],
      clips: [clip("left", 0, 500), clip("right", 500, 500)],
    };
    const html = renderToString(<Timeline
      tracks={[track]} markers={[]} sampleRate={48_000} tempoBpm={120} revision={2}
      playheadSample={500} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null}
      snapMode="off" onSnapModeChange={() => {}} onSelectionChange={() => {}}
      onApplyBatch={() => {}} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
      loopEnabled={false} loopStart={0} loopEnd={0}
      expandedTrackIds={new Set()} parameterMetadata={[]}
    />);

    expect((html.match(/class="timeline-region"/g) ?? [])).toHaveLength(2);
    expect((html.match(/role="option"/g) ?? [])).toHaveLength(2);
  });
});

describe("Timeline viewport sizing", () => {
  it("fills the available viewport below the toolbar and horizontal scrollbar", () => {
    const availableContentHeight = 820 - 30 - 14;
    expect(timelineContentHeight(availableContentHeight, 48)).toBe(776);
  });

  it("keeps taller track layouts scrollable and preserves the minimum height", () => {
    expect(timelineContentHeight(400, 620)).toBe(620);
    expect(timelineContentHeight(280, 48)).toBe(360);
  });
});

import { automationValueToY, automationYToValue } from "./Timeline";

describe("Automation UI helper tests", () => {
  it("correctly converts values to Y coordinates", () => {
    // value 0.5 in [0, 1] range with height 60 should be y = 30
    expect(automationValueToY(0.5, 0, 1, 60)).toBeCloseTo(30);
    // value 1.0 in [0, 1] range with height 60 should be y = 0
    expect(automationValueToY(1.0, 0, 1, 60)).toBeCloseTo(0);
    // value 0.0 in [0, 1] range with height 60 should be y = 60
    expect(automationValueToY(0.0, 0, 1, 60)).toBeCloseTo(60);

    // Custom range [-10, 10]
    expect(automationValueToY(0.0, -10, 10, 100)).toBeCloseTo(50);
  });

  it("correctly converts Y coordinates back to values", () => {
    // y = 30 with [0, 1] range and height 60 should be value 0.5
    expect(automationYToValue(30, 0, 1, 60)).toBeCloseTo(0.5);
    // y = 0 with [0, 1] range and height 60 should be value 1.0
    expect(automationYToValue(0, 0, 1, 60)).toBeCloseTo(1.0);
    // y = 60 with [0, 1] range and height 60 should be value 0.0
    expect(automationYToValue(60, 0, 1, 60)).toBeCloseTo(0.0);

    // Custom range [-10, 10]
    expect(automationYToValue(50, -10, 10, 100)).toBeCloseTo(0.0);
  });
});

it("only draws automation curves for expanded tracks and keeps native fader values inside the lane", () => {
  const track: TrackDetail = {
    track_id: "track", kind: "audio", name: "Audio", gain_db: -16, pan: 0,
    mute: false, solo: false, effects: [], plugin_health: [], clips: [],
    automation: [{ id: "fader", target: { kind: "track_fader", track: "track" },
      timebase: "absolute_sample", state: { state: "active" },
      points: [{ at: { type: "absolute", start: 0 }, value: -16 }] }],
  };
  const render = (expanded: boolean) => renderToString(<Timeline
    tracks={[track]} markers={[]} sampleRate={48000} tempoBpm={120} revision={2}
    playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null}
    snapMode="off" onSnapModeChange={() => {}} onSelectionChange={() => {}}
    onApplyBatch={() => {}} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
    loopEnabled={false} loopStart={0} loopEnd={0}
    expandedTrackIds={new Set(expanded ? ["track"] : [])} parameterMetadata={[]}
  />);
  expect(render(false)).not.toContain("<circle");
  const expanded = render(true);
  const cy = Number(expanded.match(/cy="([^"]+)"/)?.[1]);
  expect(cy).toBeGreaterThanOrEqual(0);
  expect(cy).toBeLessThanOrEqual(60);
});
