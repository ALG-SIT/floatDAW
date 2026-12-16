// @vitest-environment jsdom
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
import React, { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { SectionNavigator, SongOverview } from "./components/SongMap";
import { I18nProvider } from "./i18n";
import { SECTION_REPEAT_ACTION, type SectionLoop } from "./sectionSelection";
import { useSectionNavigation } from "./useSectionNavigation";
import type { DesktopState, HistoryEntry } from "./types";

const project = {
  project_path: "/tmp/demo.floatproj", sample_rate: 48000, tempo_bpm: 120, tempo_changes: [], meter_segments: [], tracks: [],
  markers: [
    { id: "intro", name: "Intro", position: { type: "absolute", start: 0 } },
    { id: "verse", name: "Verse 1", position: { type: "absolute", start: 96000 } },
    { id: "chorus", name: "Chorus", position: { type: "absolute", start: 288000 } },
  ],
} as unknown as DesktopState;
const verseLoop = { enabled: true, start: 96000, end: 288000 };

function historyEntry(loop: SectionLoop, action = SECTION_REPEAT_ACTION): HistoryEntry {
  return {
    history_entry_id: 1, label: "Loop", timestamp: 0, actor: { type: "user" }, source: "ui", action_id: action,
    base_snapshot_id: "0", resulting_snapshot_id: "1", undo_label: "Loop",
    diff_summary: { change_count: 1, affected_entities: 1, destructive_effects: 0, operations: ["set"] },
    diff: { changes: [{ target: { type: "project" }, operation: "set", before: { type: "loop_region" },
      after: { type: "loop_region", value: { loop_enabled: loop.enabled, loop_start: loop.start, loop_end: loop.end } }, quantize_error_samples: null }],
      impact: { affected_entities: 1, destructive_effects: 0 } },
  };
}

async function withNavigator(test: (find: (label: string, map?: boolean) => HTMLButtonElement, calls: unknown[][]) => Promise<void>, options: {
  canMove?: boolean; initialLoop?: SectionLoop; initialAction?: string; reject?: boolean;
} = {}) {
  const { canMove = true, initialLoop = null, initialAction, reject } = options;
  const calls: unknown[][] = [];
  function Harness() {
    const [selected, setSelected] = useState<string | null>(null);
    const [loop, setLoop] = useState(initialLoop);
    const [history, setHistory] = useState(initialLoop ? [historyEntry(initialLoop, initialAction)] : []);
    const navigation = useSectionNavigation({ loop, history, canMove, onSelect: setSelected,
      applyBatch: batch => {
        const command = batch.commands[0];
        if (command.kind !== "set_loop_region") return false;
        const { enabled, start_sample: start, end_sample: end } = command.payload;
        calls.push(["loop", enabled, start, end]);
        if (reject) return false;
        const next = { enabled, start, end };
        setLoop(next);
        setHistory([historyEntry(next)]);
        return true;
      },
      focusRange: (s, e) => { calls.push(["focus", s, e]); }, fit: () => { calls.push(["fit"]); },
      seek: sample => { calls.push(["seek", sample]); }, play: async () => { calls.push(["play"]); },
      loopLabel: s => `Loop ${s.name}`, disableLabel: "Disable loop", onError: error => { throw error; },
    });
    return <>
      <SongOverview project={project} selectedId={selected} onSelect={navigation.select} />
      <SectionNavigator project={project} selectedId={selected} onSelect={navigation.select} busy={false} onAdd={async () => true}
        onPlay={section => navigation.select(section, true)} onRepeat={navigation.toggleRepeat} ownedLoop={navigation.ownedLoop} transportDisabled={!canMove || navigation.pending} />
    </>;
  }
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () => root.render(<I18nProvider initialLanguage="en"><Harness /></I18nProvider>));
    await test((label, map = false) => {
      const scope = host.querySelector(map ? ".song-overview-labels" : ".song-section-list")!;
      const button = [...scope.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === label || b.textContent?.startsWith(label));
      if (!button) throw new Error(`Missing button ${label}`);
      return button;
    }, calls);
  } finally {
    await act(async () => root.unmount());
  }
}

const click = (button: HTMLButtonElement) => act(async () => button.click());

describe("section navigation and repeat", () => {
  it("moves the section from either entry point without a command; Play additionally starts playback", async () => {
    await withNavigator(async (find, calls) => {
      for (const map of [true, false]) {
        await click(find("Verse 1", map));
        expect(calls.splice(0)).toEqual([["focus", 96000, 288000], ["seek", 96000]]);
      }
      await click(find("Play Verse 1"));
      expect(calls).toEqual([["focus", 96000, 288000], ["seek", 96000], ["play"]]);
    });
  });

  it("toggles the same repeat button and fits the whole song only after clearing the section loop", async () => {
    await withNavigator(async (find, calls) => {
      const repeat = find("Repeat Verse 1");
      expect(repeat.getAttribute("aria-pressed")).toBe("false");
      await click(repeat);
      expect(repeat.getAttribute("aria-pressed")).toBe("true");
      await click(repeat);
      expect(repeat.getAttribute("aria-pressed")).toBe("false");
      await click(repeat);
      await click(find("Whole song"));
      expect(repeat.getAttribute("aria-pressed")).toBe("false");
      expect(calls).toEqual([["loop", true, 96000, 288000], ["loop", false, 96000, 288000],
        ["loop", true, 96000, 288000], ["loop", false, 96000, 288000], ["fit"]]);
    });
  });

  it("preserves a ruler loop at identical bounds on Whole song", async () => {
    await withNavigator(async (find, calls) => {
      expect(find("Repeat Verse 1").getAttribute("aria-pressed")).toBe("false");
      await click(find("Whole song"));
      expect(calls).toEqual([["fit"]]);
    }, { initialLoop: verseLoop, initialAction: "command.set_loop_region" });
  });

  it("does not edit loop or seek while recording, but still zooms", async () => {
    await withNavigator(async (find, calls) => {
      expect(find("Play Verse 1").disabled).toBe(true);
      expect(find("Repeat Verse 1").disabled).toBe(true);
      await click(find("Verse 1"));
      await click(find("Whole song"));
      expect(calls).toEqual([["focus", 96000, 288000], ["fit"]]);
    }, { canMove: false, initialLoop: verseLoop });
  });

  it("does not reset the viewport or fake the pressed state if disabling the loop is rejected", async () => {
    await withNavigator(async (find, calls) => {
      await click(find("Whole song"));
      expect(find("Repeat Verse 1").getAttribute("aria-pressed")).toBe("true");
      expect(calls).toEqual([["loop", false, 96000, 288000]]);
    }, { initialLoop: verseLoop, reject: true });
  });
});
