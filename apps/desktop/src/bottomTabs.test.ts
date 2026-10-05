// @vitest-environment node
import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { availableBottomTabsFor, resolveBottomTab } from "./bottomTabs";

describe("bottom dock tab availability", () => {
  it("hides every tab for an empty project", () => {
    expect(availableBottomTabsFor({ hasTracks: false, hasSelectedTrack: false, selectedClipIsMidi: false })).toEqual([]);
  });

  it("shows only the mixer when tracks exist but nothing is selected", () => {
    expect(availableBottomTabsFor({ hasTracks: true, hasSelectedTrack: false, selectedClipIsMidi: false })).toEqual(["mixer"]);
  });

  it("adds device for a selected track and piano only for a selected MIDI clip", () => {
    expect(availableBottomTabsFor({ hasTracks: true, hasSelectedTrack: true, selectedClipIsMidi: false })).toEqual(["mixer", "device"]);
    expect(availableBottomTabsFor({ hasTracks: true, hasSelectedTrack: true, selectedClipIsMidi: true })).toEqual(["mixer", "device", "piano"]);
  });

  it("never offers a clip tab (clip details live in the inspector)", () => {
    const all: string[] = availableBottomTabsFor({ hasTracks: true, hasSelectedTrack: true, selectedClipIsMidi: true });
    expect(all).not.toContain("clip");
  });

  it("falls back to the first available tab, or null when none", () => {
    expect(resolveBottomTab("piano", ["mixer", "device"])).toBe("mixer");
    expect(resolveBottomTab("device", ["mixer", "device"])).toBe("device");
    expect(resolveBottomTab("piano", [])).toBeNull();
  });
});

describe("bottom dock layout CSS", () => {
  const css = readFileSync(new URL("./song-map.css", import.meta.url), "utf8");
  it("keeps the sections sidebar full height with the dock in the timeline column", () => {
    expect(css).toMatch(/\.timeline-section > \.song-sections \{[^}]*grid-row: 1 \/ -1/);
    expect(css).toMatch(/\.timeline-section > \.bottom-dock \{[^}]*grid-column: 2/);
    expect(css).toMatch(/\.timeline-section > \.resizer-bottom \{[^}]*grid-column: 2/);
  });
  it("stacks everything in one column on narrow windows", () => {
    expect(css).toMatch(/\.timeline-section > \.bottom-dock \{ grid-column: 1; grid-row: 4; \}/);
  });
});
