// @vitest-environment jsdom
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { SectionNavigator, SongOverview } from "./components/SongMap";
import { I18nProvider } from "./i18n";
import { applySectionSelection } from "./sectionSelection";
import { songMap, type SongSection } from "./songMap";
import type { DesktopState } from "./types";

const project = {
  project_path: "/tmp/demo.floatproj", sample_rate: 48000, tempo_bpm: 120, tempo_changes: [], meter_segments: [], tracks: [],
  markers: [
    { id: "intro", name: "Intro", position: { type: "absolute", start: 0 } },
    { id: "verse", name: "Verse 1", position: { type: "absolute", start: 96000 } },
    { id: "chorus", name: "Chorus", position: { type: "absolute", start: 288000 } },
  ],
} as unknown as DesktopState;

function harness(canMove: boolean) {
  const calls: unknown[][] = [];
  const log = (...args: unknown[]) => { calls.push(args); };
  const onSelect = (section: SongSection | null) => void applySectionSelection(section, {
    applyBatch: batch => { log("batch", batch); return true; },
    seek: sample => log("seek", sample),
    focusRange: (s, e) => log("focus", s, e),
    fit: () => log("fit"),
    label: s => `Loop section: ${s.name}`,
    canMove,
  });
  return { calls, onSelect };
}

async function click(entry: "sidebar" | "map", name: string, canMove = true) {
  const { calls, onSelect } = harness(canMove);
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  await act(async () => root.render(<I18nProvider initialLanguage="en">
    <SongOverview project={project} selectedId={null} onSelect={onSelect} />
    <SectionNavigator project={project} selectedId={null} onSelect={onSelect} busy={false} onAdd={async () => true} />
  </I18nProvider>));
  const scope = host.querySelector(entry === "map" ? ".song-overview-labels" : ".song-section-list")!;
  const button = [...scope.querySelectorAll("button")].find(b => b.textContent?.includes(name))!;
  await act(async () => { button.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
  await act(async () => root.unmount());
  host.remove();
  return calls;
}

describe("section selection", () => {
  it("sets the loop to exactly the section and seeks to its start from both entry points", async () => {
    expect(songMap(project).sections[1]).toMatchObject({ start: 96000, end: 288000 });
    const expected = [
      ["focus", 96000, 288000],
      ["batch", { label: "Loop section: Verse 1", commands: [{ kind: "set_loop_region", payload: { enabled: true, start_sample: 96000, end_sample: 288000 } }] }],
      ["seek", 96000],
    ];
    const sidebar = await click("sidebar", "Verse 1");
    const map = await click("map", "Verse 1");
    expect(sidebar).toEqual(expected);
    expect(map).toEqual(sidebar);
  });

  it("whole song only fits the view and leaves loop and playhead alone", async () => {
    expect(await click("sidebar", "Whole song")).toEqual([["fit"]]);
  });

  it("does not move loop or playhead while recording, but still zooms", async () => {
    const { sections } = songMap(project);
    expect(await click("map", "Chorus", false)).toEqual([["focus", sections[2].start, sections[2].end]]);
  });

  it("does not seek when the loop command is rejected", async () => {
    const seek = vi.fn();
    await applySectionSelection(songMap(project).sections[0], {
      applyBatch: () => false, seek, focusRange: () => {}, fit: () => {}, label: () => "x", canMove: true,
    });
    expect(seek).not.toHaveBeenCalled();
  });
});
