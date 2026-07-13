import { describe, expect, it } from "vitest";
import { renderToString } from "react-dom/server";
import Timeline from "./Timeline";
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
    />);

    expect((html.match(/class="timeline-region"/g) ?? [])).toHaveLength(2);
    expect((html.match(/role="option"/g) ?? [])).toHaveLength(2);
  });
});
