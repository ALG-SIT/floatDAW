import React from "react";
import { renderToString } from "react-dom/server";
import { describe, expect, it } from "vitest";
import TrackHeader from "./TrackHeader";
import type { TrackDetail } from "../types";

const track: TrackDetail = {
  track_id: "audio-1", kind: "audio", name: "Voice", gain_db: 0, pan: 0,
  mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [],
};

it("renders transient arm state and filters the audio input selector", () => {
  const html = renderToString(<TrackHeader track={track} index={0} selected={false} gain={0} pan={0} isLast
    armed inputSource="mic-1" inputDevices={[{ id: "mic-1", name: "Studio Mic" }, { id: "midir:0", name: "Keyboard" }]}
    onArm={() => {}} onInputSource={() => {}} onSelect={() => {}} onMixChange={() => {}} onCommit={() => {}}
    onCancel={() => {}} onToggle={() => {}} onRename={() => {}} onDelete={() => {}} onReorder={() => {}}
    expanded={false} onToggleExpand={() => {}} parameterMetadata={[]} onAddAutomationLane={() => {}} onClearAutomation={() => {}} />);
  expect(html).toContain("Arm Voice");
  expect(html).toContain("record-arm active");
  expect(html).toContain("Studio Mic");
  expect(html).not.toContain("Keyboard");
  expect(html).toContain('aria-label="Voice, Mute"');
  expect(html).toContain('aria-pressed="false"');
  expect(html).toContain('aria-valuemin="-60"');
  expect(html).toContain('aria-valuemax="6"');
});
