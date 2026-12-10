import { describe, expect, it } from "vitest";
import { renderToString } from "react-dom/server";
import Timeline, { timelineContentHeight, timelineTempoViewport, timelineLoopPixels } from "./Timeline";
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

describe("Shared ruler ordering", () => {
  it("places the shared ruler before the tempo lane and offsets tracks below both", () => {
    const track: TrackDetail = {
      track_id: "track", kind: "audio", name: "Audio", gain_db: 0, pan: 0,
      mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [clip("one", 0, 500)],
    };
    const html = renderToString(<Timeline
      tracks={[track]} markers={[]} sampleRate={48_000} tempoBpm={120} revision={2}
      playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null}
      snapMode="off" onSnapModeChange={() => {}} onSelectionChange={() => {}}
      onApplyBatch={() => {}} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
      loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
      renderTempoLane={() => <section>Tempo graph</section>}
    />);
    expect((html.match(/class="timeline-sticky-ruler"/g) ?? [])).toHaveLength(1);
    expect(html.indexOf('class="timeline-sticky-ruler"')).toBeLessThan(html.indexOf('class="timeline-tempo-lane"'));
    expect(html.indexOf('class="timeline-tempo-lane"')).toBeLessThan(html.indexOf('class="timeline-region-layer"'));
    expect(html).toContain("top:160px");
  });
});

describe("Timeline toolbar controls", () => {
  it("keeps only fit, follow and snap while lane toggles live elsewhere", () => {
    const track: TrackDetail = {
      track_id: "track", kind: "audio", name: "Audio", gain_db: 0, pan: 0,
      mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [clip("one", 0, 500)],
    };
    const html = renderToString(<Timeline
      tracks={[track]} markers={[]} sampleRate={48_000} tempoBpm={120} revision={2}
      playheadSample={0} playing={false} selectedClipIds={new Set()} lastSelectedClipId={null}
      snapMode="auto" onSnapModeChange={() => {}} onSelectionChange={() => {}}
      onApplyBatch={() => {}} onApplyInternalBatch={() => {}} onConsolidate={() => {}}
      loopEnabled={false} loopStart={0} loopEnd={0} expandedTrackIds={new Set()} parameterMetadata={[]}
    />);
    const toolbar = html.match(/<div class="timeline-toolbar">([\s\S]*?)<\/div>/)?.[1] ?? "";
    expect(toolbar).toContain('data-icon="expand"');
    expect(toolbar).toContain('data-icon="target"');
    expect(toolbar).toContain('aria-label="Follow"');
    expect(toolbar).toMatch(/aria-pressed="(?:true|false)"/);
    expect(toolbar).toContain('aria-label="Snap"');
    expect(toolbar).not.toContain('data-icon="minus"');
    expect(toolbar).not.toContain('data-icon="plus"');
    expect(toolbar).not.toContain("Tempo map");
    expect(toolbar).not.toContain("Chords");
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
  const automationMarkup = (expanded: boolean) => render(expanded).match(/<div class="timeline-automation-layer"[\s\S]*?<\/div><canvas class="timeline-overlay"/)?.[0] ?? "";
  expect(automationMarkup(false)).not.toContain("<circle");
  const expanded = automationMarkup(true);
  const cy = Number(expanded.match(/cy="([^"]+)"/)?.[1]);
  expect(cy).toBeGreaterThanOrEqual(0);
  expect(cy).toBeLessThanOrEqual(60);
});


describe("Tempo lane arrangement geometry", () => {
  it("uses sample spacing across tempo changes and follows scrolling, zoom and resize", () => {
    const timebase = {
      startSample: 0, endSample: 240_000, widthPx: 1000, heightPx: 400,
      trackCount: 1, laneHeightPx: 80, sampleRate: 48_000, tempoBpm: 120, dpr: 1,
      tempoChanges: [
        { id: "origin", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" as const },
        { id: "slow", start_beat: 3_840_000, start_sample: 96_000, bpm: 60, curve: "constant" as const },
      ],
    };
    const initial = timelineTempoViewport({ startSample: 0, samplesPerPixel: 240 }, 1000, timebase);
    expect(initial.tickToX(3_840_000)).toBe(400);
    expect(initial.tickToX(5_760_000)).toBe(800);
    expect(initial.xToTick(800)).toBe(5_760_000);
    const scrolled = timelineTempoViewport({ startSample: 48_000, samplesPerPixel: 240 }, 1000, timebase);
    expect(scrolled.tickToX(3_840_000)).toBe(200);
    const zoomed = timelineTempoViewport({ startSample: 48_000, samplesPerPixel: 120 }, 600, timebase);
    expect(zoomed.tickToX(3_840_000)).toBe(400);
    expect(zoomed.xToTick(400)).toBe(3_840_000);
    expect(zoomed.endTick).toBe(4_320_000);
  });
});


describe("Shared loop highlight", () => {
  it("uses the shared sample viewport for zoom, scroll and clipped range boundaries", () => {
    expect(timelineLoopPixels(24_000, 96_000, { startSample: 0, samplesPerPixel: 240 }, 800))
      .toEqual({ left: 100, width: 300, startVisible: true, endVisible: true });
    expect(timelineLoopPixels(24_000, 96_000, { startSample: 48_000, samplesPerPixel: 120 }, 300))
      .toEqual({ left: 0, width: 300, startVisible: false, endVisible: false });
    expect(timelineLoopPixels(24_000, 96_000, { startSample: 96_000, samplesPerPixel: 120 }, 300)).toBeNull();
    expect(timelineLoopPixels(96_000, 24_000, { startSample: 0, samplesPerPixel: 240 }, 800)).toBeNull();
  });
});
