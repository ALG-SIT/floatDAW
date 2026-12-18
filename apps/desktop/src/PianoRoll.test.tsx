// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, it, expect, afterEach, vi } from "vitest";
import {
  tickToX,
  xToTick,
  keyToY,
  yToKey,
  createMidiNoteAtGridPosition,
  getSnapTicks,
  snapTick,
  midiValueToY,
  yToMidiValue,
  isNoteSelected,
  findNonCollidingPasteShift,
  getNotesInRubberband,
  isBlackKey,
  TICKS_PER_QUARTER,
  DEFAULT_NOTE_LEN,
  PianoRoll,
  getPianoRollInitialScrollTop,
  clipRelativePlayheadTick,
  anchoredScrollOffset,
  clampZoom,
  noteHitZone,
  PIANO_ZOOM_X_RANGE,
} from "./PianoRoll";
import { I18nProvider } from "./i18n";
import { dispatchEditorZoom, editorZoomActionForKey } from "./editorZoom";
import type { Batch, ClipDetail, Command, MidiNote } from "./types";
import { midiNoteMagicId } from "./partnerMagic";

afterEach(() => {
  vi.unstubAllGlobals();
  localStorage.clear();
  document.body.innerHTML = "";
});

function makeMidiClip(notes: MidiNote[], clipId = "clip-1"): ClipDetail {
  return {
    clip_id: clipId,
    placement: { type: "musical", start: 0 },
    extent: { type: "musical", len: TICKS_PER_QUARTER * 16 },
    content: {
      type: "midi",
      value: {
        notes,
        events: [],
        local_start: 0,
        local_len: TICKS_PER_QUARTER * 16,
      },
    },
    fades: { fade_in: null, fade_out: null },
    gain_db: 0,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((complete) => { resolve = complete; });
  return { promise, resolve };
}

describe("PianoRoll Coordinates and Helpers", () => {
  it("moves a pasted group by one shared grid quantum to avoid value-identical note IDs", () => {
    const notes = [
      { start: 0, len: 120, key: 60, velocity: 90 },
      { start: 240, len: 120, key: 64, velocity: 80 },
    ];
    expect(findNonCollidingPasteShift(notes, notes, 0, 0, 960, 120)).toBe(120);
    expect(findNonCollidingPasteShift(notes, notes, 960, 0, 960, 120)).toBe(960);
  });

  it("returns no paste shift when every in-bounds group placement collides", () => {
    const note = { start: 0, len: 120, key: 60, velocity: 90 };
    expect(findNonCollidingPasteShift([note], [
      note,
      { ...note, start: 120 },
      { ...note, start: 240 },
    ], 0, 0, 240, 120)).toBeNull();
  });

  it("renders distinct fills for notes with different velocities", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const root = createRoot(host);
    await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
      clip={makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 32 }, { start: DEFAULT_NOTE_LEN, len: DEFAULT_NOTE_LEN, key: 126, velocity: 127 }])}
      busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false} sampleRate={48_000}
      tempoBpm={120} tempoChanges={[]} meterSegments={[]} snapMode="1/16" onSnapModeChange={() => {}} onAudition={() => {}} />
    </I18nProvider>));
    const notes = host.querySelectorAll<HTMLElement>(".grid-note");
    expect(notes).toHaveLength(2);
    expect(notes[0].style.backgroundColor).toBe("rgb(68, 165, 125)");
    expect(notes[1].style.backgroundColor).toBe("rgb(225, 65, 45)");
    await act(async () => root.unmount());
  });

  describe("Coordinate conversion", () => {
    it("subtracts an absolute clip start from the project playhead", () => {
      const viewport = {
        startSample: 0, endSample: 96_000, widthPx: 100, heightPx: 100,
        laneHeightPx: 80, trackCount: 1, dpr: 1, sampleRate: 48_000, tempoBpm: 120,
      };
      const absolute = { placement: { type: "absolute" as const, start: 48_000 } };
      expect(clipRelativePlayheadTick(48_000, absolute, viewport)).toBe(0);
      expect(clipRelativePlayheadTick(72_000, absolute, viewport)).toBe(TICKS_PER_QUARTER);
    });

    it("converts ticks to X coordinates and vice-versa", () => {
      const zoomX = 100; // 100 pixels per beat (960,000 ticks)
      const tick = 960_000;
      expect(tickToX(tick, zoomX)).toBe(100);
      expect(xToTick(100, zoomX)).toBe(tick);

      const halfTick = 480_000;
      expect(tickToX(halfTick, zoomX)).toBe(50);
      expect(xToTick(50, zoomX)).toBe(halfTick);
    });

    it("converts keys to Y coordinates and vice-versa", () => {
      const zoomY = 20; // 20 pixels per key height
      // key 127 is top (Y = 0)
      expect(keyToY(127, zoomY)).toBe(0);
      expect(yToKey(0, zoomY)).toBe(127);

      // key 126 is Y = 20
      expect(keyToY(126, zoomY)).toBe(20);
      expect(yToKey(20, zoomY)).toBe(126);

      // middle C is key 60
      const expectedY = (127 - 60) * 20;
      expect(keyToY(60, zoomY)).toBe(expectedY);
      expect(yToKey(expectedY, zoomY)).toBe(60);
    });
  });

  describe("Keyboard routing", () => {
    it("displays imported MIDI notes relative to the clip content local_start", async () => {
      const clip = makeMidiClip([{ start: 3 * TICKS_PER_QUARTER, len: DEFAULT_NOTE_LEN, key: 60, velocity: 96 }]);
      if (clip.content.type === "midi") clip.content.value.local_start = TICKS_PER_QUARTER;
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={clip} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const note = host.querySelector<HTMLElement>(".grid-note")!;
      expect(note.style.left).toBe(`${tickToX(2 * TICKS_PER_QUARTER, 150)}px`);
      await act(async () => root.unmount()); host.remove();
    });

    it("stores a newly drawn MIDI note at its source-local tick after local_start", async () => {
      const clip = makeMidiClip([]);
      if (clip.content.type === "midi") clip.content.value.local_start = TICKS_PER_QUARTER;
      const apply = vi.fn();
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={clip} busy={false} onApplyBatch={apply} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const grid = host.querySelector<HTMLElement>(".grid-notes-area")!;
      await act(async () => grid.dispatchEvent(new MouseEvent("mousedown", {
        bubbles: true, button: 0, clientX: 500, clientY: 500,
      })));
      await act(async () => grid.dispatchEvent(new MouseEvent("mouseup", {
        bubbles: true, button: 0, clientX: 500, clientY: 500,
      })));
      expect(apply.mock.calls[0]?.[0].commands[0]).toMatchObject({
        kind: "add_notes",
        payload: { notes: [{ start: xToTick(500, 150) + TICKS_PER_QUARTER }] },
      });
      await act(async () => root.unmount()); host.remove();
    });

    it("keeps committed notes visible while drawing a new note", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const existing = { start: 0, len: DEFAULT_NOTE_LEN, key: 60, velocity: 96 };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([existing])} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const grid = host.querySelector<HTMLElement>(".grid-notes-area")!;
      await act(async () => grid.dispatchEvent(new MouseEvent("mousedown", {
        bubbles: true, button: 0, clientX: 500, clientY: 500,
      })));
      // 押下だけでは前回の長さのプレビューを出さない。確定済みノートはそのまま見える。
      expect(host.querySelectorAll(".grid-note")).toHaveLength(1);
      expect(Array.from(host.querySelectorAll<HTMLElement>(".grid-note")).some(note => note.style.left === "0px"))
        .toBe(true);
      // 閾値を超えて動かすとドラッグ中のノートが現れ、既存ノートも見えたまま。
      await act(async () => grid.dispatchEvent(new MouseEvent("mousemove", {
        bubbles: true, buttons: 1, clientX: 560, clientY: 500,
      })));
      expect(host.querySelectorAll(".grid-note")).toHaveLength(2);
      expect(Array.from(host.querySelectorAll<HTMLElement>(".grid-note")).some(note => note.style.left === "0px"))
        .toBe(true);
      await act(async () => root.unmount()); host.remove();
    });

    it.each(["move", "resize"] as const)("keeps unselected notes visible during a %s preview", async (gesture) => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const notes = [
        { start: 0, len: DEFAULT_NOTE_LEN, key: 100, velocity: 96 },
        { start: 2 * TICKS_PER_QUARTER, len: DEFAULT_NOTE_LEN, key: 90, velocity: 80 },
      ];
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip(notes)} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      await act(async () => host.querySelector<HTMLButtonElement>(".piano-tool-selector button")!.click());
      const grid = host.querySelector<HTMLElement>(".grid-notes-area")!;
      const [selected, untouched] = Array.from(host.querySelectorAll<HTMLElement>(".grid-note"));
      const initialUntouched = { left: untouched.style.left, top: untouched.style.top, width: untouched.style.width };
      const initialSelected = { left: selected.style.left, width: selected.style.width };
      const startX = Number.parseFloat(selected.style.left) + (gesture === "move" ? 8 : Number.parseFloat(selected.style.width) - 2);
      const startY = Number.parseFloat(selected.style.top) + 8;
      await act(async () => grid.dispatchEvent(new MouseEvent("mousedown", {
        bubbles: true, button: 0, detail: 1, clientX: startX, clientY: startY,
      })));
      await act(async () => grid.dispatchEvent(new MouseEvent("mousemove", {
        bubbles: true, buttons: 1, clientX: startX + 24, clientY: startY,
      })));
      const previewNotes = Array.from(host.querySelectorAll<HTMLElement>(".grid-note"));
      expect(previewNotes).toHaveLength(2);
      expect(previewNotes[0]).toBe(selected);
      expect(previewNotes[0].classList.contains("selected")).toBe(true);
      expect(previewNotes[1]).toBe(untouched);
      expect({ left: previewNotes[1].style.left, top: previewNotes[1].style.top, width: previewNotes[1].style.width })
        .toEqual(initialUntouched);
      expect(gesture === "move" ? previewNotes[0].style.left : previewNotes[0].style.width)
        .not.toBe(gesture === "move" ? initialSelected.left : initialSelected.width);
      await act(async () => root.unmount()); host.remove();
    });

    it("clears hidden controller selection and cancels its drag without touching MIDI data", async () => {
      const clip = makeMidiClip([]);
      if (clip.content.type === "midi") clip.content.value.events = [{ at: 0, channel: 0, kind: { kind: "pitch_bend", value: 8192 } }];
      const host = document.createElement("div");
      document.body.append(host);
      const root = createRoot(host);
      const onApplyBatch = vi.fn();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={clip} busy={false} onApplyBatch={onApplyBatch} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const toggle = host.querySelectorAll<HTMLButtonElement>(".piano-lane-toggles button")[1];
      expect(toggle.getAttribute("aria-expanded")).toBe("false");
      expect(host.querySelector<HTMLElement>(".piano-cc-pb-lane")?.hidden).toBe(true);
      expect(host.querySelector<HTMLElement>(".piano-ux-velocity-lane")?.hidden).toBe(true);
      expect(host.querySelectorAll<HTMLButtonElement>(".piano-lane-toggles button")[0].getAttribute("aria-expanded")).toBe("false");
      await act(async () => toggle.click());
      expect(toggle.getAttribute("aria-expanded")).toBe("true");
      const lane = host.querySelector<HTMLElement>(".cc-timeline-wrapper")!;
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 0, clientY: 26 })));
      expect(host.querySelector(".cc-event-node.selected")).not.toBeNull();
      await act(async () => toggle.click());
      expect(host.querySelector(".cc-event-node.selected")).toBeNull();
      await act(async () => toggle.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true })));
      await act(async () => toggle.click());
      await act(async () => lane.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, buttons: 1, clientX: 80, clientY: 40 })));
      await act(async () => lane.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, button: 0 })));
      expect(onApplyBatch).not.toHaveBeenCalled();
      await act(async () => root.unmount());
      host.remove();
    });

    it("renders only notes inside the scrolled piano-roll viewport", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([
          { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 },
          { start: 0, len: DEFAULT_NOTE_LEN, key: 20, velocity: 96 },
        ])} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const scroller = host.querySelector<HTMLElement>(".piano-roll-workspace")!;
      Object.defineProperty(scroller, "clientHeight", { value: 180 });
      Object.defineProperty(scroller, "clientWidth", { value: 500 });
      scroller.scrollTop = 1_900;
      await act(async () => scroller.dispatchEvent(new Event("scroll", { bubbles: true })));
      expect(host.querySelector('.grid-note[style*="top: 0px"]')).toBeNull();
      expect(host.querySelector('.grid-note[style*="top: 1926px"]')).not.toBeNull();
      await act(async () => root.unmount()); host.remove();
    });

    it("keeps grid work bounded for a very long clip", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const clip = makeMidiClip([]);
      clip.extent = { type: "musical", len: TICKS_PER_QUARTER * 100_000 };
      if (clip.content.type === "midi") clip.content.value.local_len = TICKS_PER_QUARTER * 100_000;
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={clip} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      expect(host.querySelectorAll(".grid-vertical-lines .grid-v-line").length).toBeLessThan(12);
      await act(async () => root.unmount()); host.remove();
    });

    it("auditions the clicked piano key", async () => {
      const host = document.createElement("div");
      document.body.append(host);
      const root = createRoot(host);
      const onAudition = vi.fn();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([])} busy={false} onApplyBatch={() => {}} onAudition={onAudition}
        playheadSample={0} playing={false} sampleRate={48_000} tempoBpm={120} tempoChanges={[]}
        snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const key = host.querySelector<HTMLElement>('.keyboard-key[data-key="60"]')!;
      await act(async () => key.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 })));
      expect(onAudition).toHaveBeenCalledWith(60, undefined);
      await act(async () => root.unmount());
      host.remove();
    });

    it("stacks the sticky keyboard above the scrolling playhead so the line never crosses the keys", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([])} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const z = (selector: string) => Number(host.querySelector<HTMLElement>(selector)!.style.zIndex);
      expect(z(".piano-keyboard")).toBeGreaterThan(z(".playhead-line"));
      await act(async () => root.unmount());
      host.remove();
    });

    it("updates the playhead without replacing the memoized note layer", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const oldAudition = vi.fn();
      const newAudition = vi.fn();
      const props = {
        clip: makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 60, velocity: 90 }]),
        busy: false, onApplyBatch: () => {}, playing: false, sampleRate: 48_000,
        tempoBpm: 120, tempoChanges: [], snapMode: "off" as const, onSnapModeChange: () => {},
      };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll {...props} onAudition={oldAudition} playheadSample={0} /></I18nProvider>));
      const note = host.querySelector(".grid-note");
      const playhead = host.querySelector<HTMLElement>(".playhead-line")!;
      const initialTransform = playhead.style.transform;
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll {...props} onAudition={newAudition} playheadSample={24_000} /></I18nProvider>));
      expect(host.querySelector(".grid-note")).toBe(note);
      expect(playhead.style.transform).not.toBe(initialTransform);
      await act(async () => host.querySelector<HTMLElement>('.keyboard-key[data-key="60"]')!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 })));
      expect(oldAudition).not.toHaveBeenCalled();
      expect(newAudition).toHaveBeenCalledWith(60, undefined);
      await act(async () => root.unmount()); host.remove();
    });

    it("quantizes selected notes with Q without intercepting modified shortcuts", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const apply = vi.fn();
      const note = { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([note])} busy={false} onApplyBatch={apply} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      await act(async () => host.querySelector<HTMLElement>(".grid-notes-area")!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 4, clientY: 4 })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "q", metaKey: true, bubbles: true, cancelable: true })));
      expect(apply).not.toHaveBeenCalled();
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "q", bubbles: true, cancelable: true })));
      expect(apply).toHaveBeenCalledWith(expect.objectContaining({ commands: [{ kind: "quantize_notes", payload: { clip_id: "clip-1", note_ids: [note], grid: TICKS_PER_QUARTER / 4, strength: 1 } }] }));
      await act(async () => root.unmount()); host.remove();
    });

    async function mountNoteTools() {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const apply = vi.fn();
      const note = { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([note])} busy={false} onApplyBatch={apply} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="auto" onSnapModeChange={() => {}}
      /></I18nProvider>));
      return { host, apply, note, destroy: async () => { await act(async () => root.unmount()); host.remove(); } };
    }

    it("selects the right-clicked note and passes it to the context action", async () => {
      const { host, apply, note, destroy } = await mountNoteTools();
      try {
        await act(async () => host.querySelector(".grid-note")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, button: 2, cancelable: true })));
        expect(host.querySelector(".grid-note.selected")).not.toBeNull();
        const item = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(el => el.textContent?.includes("Humanize"));
        await act(async () => item!.click());
        expect(apply).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ commands: [{ kind: "humanize_notes", payload: expect.objectContaining({ clip_id: "clip-1", note_ids: [note] }) }] }));
      } finally { await destroy(); }
    });

    it.each([["H", "humanize_notes"], ["L", "legato_notes"]])("routes Shift+%s to the note edit", async (key, kind) => {
      const { host, apply, destroy } = await mountNoteTools();
      try {
        const editor = host.querySelector(".piano-roll-workspace")!;
        await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true })));
        await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey: true, bubbles: true, cancelable: true })));
        expect(apply).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ commands: [expect.objectContaining({ kind })] }));
      } finally { await destroy(); }
    });

    it("switches between expression lanes and can close the active one", async () => {
      const { host, destroy } = await mountNoteTools();
      try {
        const [velocity, controllers] = host.querySelectorAll<HTMLButtonElement>(".piano-lane-toggles button");
        const lane = (button: HTMLButtonElement) => document.getElementById(button.getAttribute("aria-controls")!)!;
        await act(async () => velocity.click());
        expect(lane(velocity).hidden).toBe(false);
        await act(async () => controllers.click());
        expect(velocity.getAttribute("aria-expanded")).toBe("false");
        expect(lane(velocity).hidden).toBe(true);
        expect(lane(controllers).hidden).toBe(false);
        await act(async () => controllers.click());
        expect(lane(controllers).hidden).toBe(true);
      } finally { await destroy(); }
    });

    it("opens quantize settings separately from applying quantize", async () => {
      const { host, apply, note, destroy } = await mountNoteTools();
      try {
        const editor = host.querySelector(".piano-roll-workspace")!;
        await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true })));
        const settings = host.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
        await act(async () => settings.click());
        expect(apply).not.toHaveBeenCalled();
        expect(document.querySelectorAll('.piano-quantize-settings input[type="range"]')).toHaveLength(2);
        const end = document.querySelector<HTMLInputElement>('.piano-quantize-settings input[type="checkbox"]')!;
        await act(async () => end.click());
        expect(JSON.parse(localStorage.getItem("float.quantize.preferences")!).quantizeEnd).toBe(true);
        await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label="Quantize"]')!.click());
        expect(apply).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ commands: [{ kind: "quantize_notes", payload: expect.objectContaining({ note_ids: [note], quantize_end: true }) }] }));
      } finally { await destroy(); }
    });

    it("receives View menu zoom while focus is inside the piano roll", async () => {
      const { host, destroy } = await mountNoteTools();
      try {
        const editor = host.querySelector<HTMLElement>(".piano-roll-workspace")!;
        const grid = host.querySelector<HTMLElement>(".piano-roll-grid-wrapper")!;
        const width = () => parseFloat(grid.style.width);
        const fallback = vi.fn();
        const initial = width();
        await act(async () => dispatchEditorZoom("in", editor, fallback));
        expect(width()).toBeGreaterThan(initial);
        await act(async () => dispatchEditorZoom("out", editor, fallback));
        await act(async () => dispatchEditorZoom("out", editor, fallback));
        expect(width()).toBeLessThan(initial);
        Object.defineProperty(editor, "clientWidth", { configurable: true, value: 60 + 400 });
        await act(async () => dispatchEditorZoom("fit", editor, fallback));
        expect(width()).toBeGreaterThan(0);
        expect(fallback).not.toHaveBeenCalled();
        await act(async () => dispatchEditorZoom("in", document.body, fallback));
        expect(fallback).toHaveBeenCalledWith("in");
      } finally { await destroy(); }
    });

    it("zooms vertically from the View menu, palette, and Option/Alt +/− within the Alt+wheel range", async () => {
      const { host, apply, destroy } = await mountNoteTools();
      // Mirrors App's global keydown routing, which sends zoom keys to the focused editor.
      const route = (event: KeyboardEvent) => {
        const action = editorZoomActionForKey(event);
        if (action) dispatchEditorZoom(action, document.activeElement, fallback);
      };
      const fallback = vi.fn();
      window.addEventListener("keydown", route);
      try {
        const editor = host.querySelector<HTMLElement>(".piano-roll-workspace")!;
        const grid = host.querySelector<HTMLElement>(".piano-roll-grid-wrapper")!;
        const size = () => [parseFloat(grid.style.width), parseFloat(grid.style.height)];
        const [width, initialHeight] = size();
        await act(async () => dispatchEditorZoom("inY", editor, fallback));
        expect(size()[0]).toBe(width);
        expect(size()[1]).toBeGreaterThan(initialHeight);
        await act(async () => dispatchEditorZoom("outY", editor, fallback));
        await act(async () => dispatchEditorZoom("outY", editor, fallback));
        expect(size()[1]).toBeLessThan(initialHeight);

        editor.focus();
        const before = size()[1];
        // macOS reports Option+= as "≠"; the chord is matched by physical key.
        const zoomIn = new KeyboardEvent("keydown", { key: "≠", code: "Equal", altKey: true, bubbles: true, cancelable: true });
        await act(async () => editor.dispatchEvent(zoomIn));
        expect(zoomIn.defaultPrevented).toBe(false);
        expect(size()[1]).toBeGreaterThan(before);
        expect(size()[0]).toBe(width);
        await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "–", code: "Minus", altKey: true, bubbles: true, cancelable: true })));
        expect(size()[1]).toBeCloseTo(before, 5);
        expect(apply).not.toHaveBeenCalled();

        // The keyboard path stops at the same limit as Alt+wheel.
        for (let step = 0; step < 40; step += 1) await act(async () => dispatchEditorZoom("inY", editor, fallback));
        const max = size()[1];
        await act(async () => editor.dispatchEvent(new WheelEvent("wheel", { altKey: true, deltaY: -400, cancelable: true })));
        expect(size()[1]).toBe(max);
        for (let step = 0; step < 40; step += 1) await act(async () => editor.dispatchEvent(new WheelEvent("wheel", { altKey: true, deltaY: 400, cancelable: true })));
        const min = size()[1];
        await act(async () => dispatchEditorZoom("outY", editor, fallback));
        expect(size()[1]).toBe(min);
        expect(fallback).not.toHaveBeenCalled();
      } finally { window.removeEventListener("keydown", route); await destroy(); }
    });

    it("opens the note menu from the keyboard at the selection and returns focus on Escape", async () => {
      const { host, apply, destroy } = await mountNoteTools();
      const key = async (target: Element, init: KeyboardEventInit) => {
        const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init });
        await act(async () => target.dispatchEvent(event));
        return event;
      };
      const menu = () => document.querySelector<HTMLElement>('.piano-note-menu[role="menu"]');
      try {
        const editor = host.querySelector<HTMLElement>(".piano-roll-workspace")!;
        editor.focus();
        // Nothing selected: the key does nothing and is left to the platform.
        const idle = await key(editor, { key: "ContextMenu" });
        expect(menu()).toBeNull();
        expect(idle.defaultPrevented).toBe(false);

        await key(editor, { key: "a", ctrlKey: true });
        const note = host.querySelector<HTMLElement>(".grid-note.selected")!;
        note.getBoundingClientRect = () => ({ left: 120, top: 180, right: 160, bottom: 200, width: 40, height: 20, x: 120, y: 180, toJSON: () => ({}) });
        const opened = await key(editor, { key: "ContextMenu" });
        expect(opened.defaultPrevented).toBe(true);
        expect(menu()).not.toBeNull();
        expect([menu()!.style.left, menu()!.style.top]).toEqual(["120px", "200px"]);
        expect(menu()!.contains(document.activeElement)).toBe(true);
        await key(document.activeElement!, { key: "Escape" });
        expect(menu()).toBeNull();
        expect(document.activeElement).toBe(editor);
        expect(host.querySelector(".grid-note.selected")).not.toBeNull();

        await key(editor, { key: "F10", shiftKey: true });
        expect(menu()).not.toBeNull();
        const humanize = [...menu()!.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(item => item.textContent?.includes("Humanize"))!;
        await act(async () => humanize.click());
        expect(apply).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ commands: [expect.objectContaining({ kind: "humanize_notes" })] }));

        // Text fields and selects inside the piano roll keep the key.
        const select = host.querySelector<HTMLSelectElement>(".piano-roll-toolbar select")!;
        const typed = await key(select, { key: "ContextMenu" });
        expect(typed.defaultPrevented).toBe(false);
        expect(menu()).toBeNull();
      } finally { await destroy(); }
    });

    it("zooms horizontally with Cmd/Ctrl wheel and native pinch, and vertically with Alt wheel alone", async () => {
      const { host, destroy } = await mountNoteTools();
      try {
        const editor = host.querySelector(".piano-roll-workspace")!;
        const grid = host.querySelector<HTMLElement>(".piano-roll-grid-wrapper")!;
        const size = () => [parseFloat(grid.style.width), parseFloat(grid.style.height)];
        const [initialWidth, initialHeight] = size();
        const horizontal = new WheelEvent("wheel", { ctrlKey: true, deltaY: -100, cancelable: true });
        await act(async () => editor.dispatchEvent(horizontal));
        expect(horizontal.defaultPrevented).toBe(true);
        const [width, height] = size();
        expect(width).toBeGreaterThan(initialWidth);
        expect(height).toBe(initialHeight);
        const vertical = new WheelEvent("wheel", { altKey: true, deltaY: -100, cancelable: true });
        await act(async () => editor.dispatchEvent(vertical));
        expect(vertical.defaultPrevented).toBe(true);
        expect(size()[0]).toBe(width);
        expect(size()[1]).toBeGreaterThan(height);
        await act(async () => {
          editor.dispatchEvent(new Event("gesturestart", { cancelable: true }));
          editor.dispatchEvent(Object.assign(new MouseEvent("gesturechange", { cancelable: true }), { scale: 1.2 }));
        });
        expect(size()[0]).toBeGreaterThan(width);
      } finally { await destroy(); }
    });

    it("uses saved quantize settings for selected notes", async () => {
      localStorage.setItem("float.quantize.preferences", JSON.stringify({ grid: "1/64t", strength: 0.5, swing: 0.75, quantizeEnd: true }));
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const apply = vi.fn();
      const note = { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([note])} pitchBendRange={12} busy={false} onApplyBatch={apply} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      await act(async () => host.querySelector<HTMLElement>(".grid-notes-area")!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 4, clientY: 4 })));
      await act(async () => host.querySelector<HTMLElement>(".piano-roll-container")!.dispatchEvent(new KeyboardEvent("keydown", { key: "q", bubbles: true })));
      expect(apply).toHaveBeenCalledWith(expect.objectContaining({ commands: [{ kind: "quantize_notes", payload: { clip_id: "clip-1", note_ids: [note], grid: 40_000, strength: 0.5, swing: 0.75, quantize_end: true } }] }));
      await act(async () => root.unmount()); host.remove();
    });

    it("copies and pastes selected MIDI notes through CommandBus", async () => {
      const host = document.createElement("div");
      document.body.append(host);
      const root = createRoot(host);
      const onApplyBatch = vi.fn();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 }])}
        busy={false} onApplyBatch={onApplyBatch} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const area = host.querySelector<HTMLElement>(".grid-notes-area")!;
      await act(async () => area.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 4, clientY: 4 })));
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "c", metaKey: true, bubbles: true, cancelable: true })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "v", metaKey: true, bubbles: true, cancelable: true })));
      expect(onApplyBatch).toHaveBeenCalledWith(expect.objectContaining({ commands: [expect.objectContaining({ kind: "add_notes" })] }));
      expect(onApplyBatch.mock.calls.at(-1)?.[0].label).toBe("Paste MIDI data");
      const pasted = onApplyBatch.mock.calls.at(-1)?.[0].commands[0];
      expect(pasted).toMatchObject({ kind: "add_notes" });
      if (pasted?.kind === "add_notes") expect(pasted.payload.notes[0].start).toBeGreaterThan(0);
      await act(async () => root.unmount());
      host.remove();
    });

    it("keeps the existing selection when the MIDI paste batch is rejected", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const onApplyBatch = vi.fn(async (_batch: Batch) => false);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([
          { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 },
          { start: TICKS_PER_QUARTER * 4, len: DEFAULT_NOTE_LEN, key: 127, velocity: 80 },
        ])}
        busy={false} onApplyBatch={onApplyBatch} playheadSample={0} playing={false} sampleRate={48_000}
        tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const area = host.querySelector<HTMLElement>(".grid-notes-area")!;
      await act(async () => area.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 4, clientY: 4 })));
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "c", ctrlKey: true, bubbles: true, cancelable: true })));
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(1);
      await act(async () => area.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, shiftKey: true, clientX: 610, clientY: 4 })));
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(2);
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "v", ctrlKey: true, bubbles: true, cancelable: true })));
      expect(onApplyBatch.mock.calls.at(-1)?.[0].label).toBe("Paste MIDI data");
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(2);
      expect(host.querySelectorAll(".grid-note")).toHaveLength(2);
      await act(async () => root.unmount()); host.remove();
    });

    it("preserves the selected MIDI notes when a cut is rejected", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      let accepted = false;
      const onApplyBatch = vi.fn(async (_batch: Batch) => accepted);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 }])}
        busy={false} onApplyBatch={onApplyBatch} playheadSample={0} playing={false} sampleRate={48_000}
        tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const area = host.querySelector<HTMLElement>(".grid-notes-area")!;
      await act(async () => area.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 4, clientY: 4 })));
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "x", ctrlKey: true, bubbles: true, cancelable: true })));
      expect(onApplyBatch).toHaveBeenCalledWith(expect.objectContaining({ commands: [expect.objectContaining({ kind: "delete_notes" })] }));
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(1);

      accepted = true;
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "x", ctrlKey: true, bubbles: true, cancelable: true })));
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(0);
      await act(async () => root.unmount()); host.remove();
    });

    it("does not apply an old paste selection after switching clips", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const applyGate = deferred<boolean>();
      const onApplyBatch = vi.fn((_batch: Batch) => applyGate.promise);
      const props = { busy: false, onApplyBatch, playheadSample: 0, playing: false, sampleRate: 48_000,
        tempoBpm: 120, tempoChanges: [], snapMode: "off" as const, onSnapModeChange: () => {} };
      const note = { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={makeMidiClip([note], "clip-a")} {...props} /></I18nProvider>));
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      const area = host.querySelector<HTMLElement>(".grid-notes-area")!;
      await act(async () => area.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 4, clientY: 4 })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "c", ctrlKey: true, bubbles: true, cancelable: true })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "v", ctrlKey: true, bubbles: true, cancelable: true })));
      expect(onApplyBatch.mock.calls[0]?.[0].commands[0]).toMatchObject({ payload: { clip: "clip-a" } });

      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={makeMidiClip([note], "clip-b")} {...props} /></I18nProvider>));
      const newArea = host.querySelector<HTMLElement>(".grid-notes-area")!;
      await act(async () => newArea.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 900, clientY: 300 })));
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(0);
      applyGate.resolve(true);
      await act(async () => { await Promise.resolve(); });
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(0);
      await act(async () => root.unmount()); host.remove();
    });

    it("does not clear a new clip selection when an old cut completes", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const applyGate = deferred<boolean>();
      const onApplyBatch = vi.fn((_batch: Batch) => applyGate.promise);
      const props = { busy: false, onApplyBatch, playheadSample: 0, playing: false, sampleRate: 48_000,
        tempoBpm: 120, tempoChanges: [], snapMode: "off" as const, onSnapModeChange: () => {} };
      const oldNote = { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 };
      const newNote = { start: TICKS_PER_QUARTER * 2, len: DEFAULT_NOTE_LEN, key: 60, velocity: 80 };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={makeMidiClip([oldNote], "clip-a")} {...props} /></I18nProvider>));
      const oldEditor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      await act(async () => host.querySelector<HTMLElement>(".grid-notes-area")!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 4, clientY: 4 })));
      await act(async () => oldEditor.dispatchEvent(new KeyboardEvent("keydown", { key: "x", ctrlKey: true, bubbles: true, cancelable: true })));

      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={makeMidiClip([newNote], "clip-b")} {...props} /></I18nProvider>));
      const newArea = host.querySelector<HTMLElement>(".grid-notes-area")!;
      const newNoteNode = host.querySelector<HTMLElement>(".grid-note")!;
      await act(async () => newArea.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0,
        clientX: Number.parseFloat(newNoteNode.style.left) + 4, clientY: Number.parseFloat(newNoteNode.style.top) + 4 })));
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(1);
      applyGate.resolve(true);
      await act(async () => { await Promise.resolve(); });
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(1);
      await act(async () => root.unmount()); host.remove();
    });

    it("does not replace a same-clip selection changed while a paste is pending", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const applyGate = deferred<boolean>();
      const onApplyBatch = vi.fn((_batch: Batch) => applyGate.promise);
      const props = { busy: false, onApplyBatch, playheadSample: 0, playing: false, sampleRate: 48_000,
        tempoBpm: 120, tempoChanges: [], snapMode: "off" as const, onSnapModeChange: () => {} };
      const notes = [
        { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 },
        { start: TICKS_PER_QUARTER * 2, len: DEFAULT_NOTE_LEN, key: 60, velocity: 80 },
      ];
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={makeMidiClip(notes)} {...props} /></I18nProvider>));
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      const area = host.querySelector<HTMLElement>(".grid-notes-area")!;
      const firstNote = host.querySelector<HTMLElement>(".grid-note")!;
      await act(async () => area.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0,
        clientX: Number.parseFloat(firstNote.style.left) + 4, clientY: Number.parseFloat(firstNote.style.top) + 4 })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "c", ctrlKey: true, bubbles: true, cancelable: true })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "v", ctrlKey: true, bubbles: true, cancelable: true })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true })));
      applyGate.resolve(true);
      await act(async () => { await Promise.resolve(); });
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(2);
      await act(async () => root.unmount()); host.remove();
    });

    it("does not clear a same-clip selection changed while a cut is pending", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const applyGate = deferred<boolean>();
      const onApplyBatch = vi.fn((_batch: Batch) => applyGate.promise);
      const notes = [
        { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 },
        { start: TICKS_PER_QUARTER * 2, len: DEFAULT_NOTE_LEN, key: 60, velocity: 80 },
      ];
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip(notes)} busy={false} onApplyBatch={onApplyBatch} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      const area = host.querySelector<HTMLElement>(".grid-notes-area")!;
      const firstNote = host.querySelector<HTMLElement>(".grid-note")!;
      await act(async () => area.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0,
        clientX: Number.parseFloat(firstNote.style.left) + 4, clientY: Number.parseFloat(firstNote.style.top) + 4 })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "x", ctrlKey: true, bubbles: true, cancelable: true })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true })));
      applyGate.resolve(true);
      await act(async () => { await Promise.resolve(); });
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(2);
      await act(async () => root.unmount()); host.remove();
    });

    it("shows feedback and sends no batch when the clip has no non-colliding paste destination", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const onApplyBatch = vi.fn();
      const clip = makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 }]);
      clip.extent = { type: "musical", len: DEFAULT_NOTE_LEN };
      clip.content.type === "midi" && (clip.content.value.local_len = DEFAULT_NOTE_LEN);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={clip} busy={false} onApplyBatch={onApplyBatch} playheadSample={0} playing={false} sampleRate={48_000}
        tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const area = host.querySelector<HTMLElement>(".grid-notes-area")!;
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      const note = host.querySelector<HTMLElement>(".grid-note")!;
      await act(async () => area.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0,
        clientX: Number.parseFloat(note.style.left) + 4, clientY: Number.parseFloat(note.style.top) + 4 })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "c", ctrlKey: true, bubbles: true, cancelable: true })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "v", ctrlKey: true, bubbles: true, cancelable: true })));
      expect(onApplyBatch).not.toHaveBeenCalled();
      expect(host.querySelector('[role="status"]')?.textContent).toContain("No non-overlapping space");
      await act(async () => root.unmount()); host.remove();
    });

    it("refreshes note virtualization when the scrolled workspace is resized", async () => {
      let notifyResize: (() => void) | null = null;
      class TestResizeObserver {
        constructor(callback: ResizeObserverCallback) {
          this.callback = callback;
        }
        callback: ResizeObserverCallback;
        observe(target: Element) {
          if (target.classList.contains("piano-roll-workspace")) {
            notifyResize = () => this.callback([{ target } as ResizeObserverEntry], this as unknown as ResizeObserver);
          }
        }
        disconnect() {}
        unobserve() {}
      }
      vi.stubGlobal("ResizeObserver", TestResizeObserver);
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 91, velocity: 96 }])}
        busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false} sampleRate={48_000}
        tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const scroller = host.querySelector<HTMLElement>(".piano-roll-workspace")!;
      Object.defineProperty(scroller, "clientWidth", { configurable: true, value: 400 });
      Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 100 });
      scroller.scrollTop = 400;
      await act(async () => scroller.dispatchEvent(new Event("scroll", { bubbles: true })));
      expect(host.querySelector(".grid-note")).toBeNull();
      Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 200 });
      await act(async () => notifyResize?.());
      expect(host.querySelector(".grid-note")).not.toBeNull();
      await act(async () => root.unmount()); host.remove();
    });

    it("keeps Partner magic note IDs aligned with original note indices after virtualization", async () => {
      let notifyResize: (() => void) | null = null;
      class TestResizeObserver {
        constructor(callback: ResizeObserverCallback) {
          this.callback = callback;
        }
        callback: ResizeObserverCallback;
        observe(target: Element) {
          if (target.classList.contains("piano-roll-workspace")) {
            notifyResize = () => this.callback([{ target } as ResizeObserverEntry], this as unknown as ResizeObserver);
          }
        }
        disconnect() {}
        unobserve() {}
      }
      vi.stubGlobal("ResizeObserver", TestResizeObserver);
      const first = { start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 96 };
      const visible = { start: 0, len: DEFAULT_NOTE_LEN, key: 100, velocity: 80 };
      const noteId = midiNoteMagicId(visible, 0);
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([first, visible])} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
        revision={1} magicCommit={{ runId: "magic-1", revision: 1, clipIds: ["clip-1"], trackIds: [], midiClipIds: ["clip-1"],
          midiNoteIds: { "clip-1": [noteId] }, emittedAtMs: Date.now() }}
      /></I18nProvider>));
      const scroller = host.querySelector<HTMLElement>(".piano-roll-workspace")!;
      Object.defineProperty(scroller, "clientWidth", { configurable: true, value: 400 });
      Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 100 });
      scroller.scrollTop = 400;
      await act(async () => { await notifyResize?.(); scroller.dispatchEvent(new Event("scroll", { bubbles: true })); });
      const visibleNode = host.querySelector<HTMLElement>(".grid-note")!;
      expect(host.querySelectorAll(".grid-note")).toHaveLength(1);
      expect(visibleNode.classList.contains("partner-magic-note")).toBe(true);
      await act(async () => root.unmount()); host.remove();
    });

    it("leaves selected note velocity unchanged when the velocity lane is clicked away from notes", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host); const apply = vi.fn();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 72 }])}
        busy={false} onApplyBatch={apply} playheadSample={0} playing={false} sampleRate={48_000}
        tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      await act(async () => host.querySelector<HTMLButtonElement>('.piano-tool-selector button')!.click());
      const grid = host.querySelector<HTMLElement>(".grid-notes-area")!;
      await act(async () => grid.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 4, clientY: 4 })));
      const lane = host.querySelector<HTMLElement>(".velocity-timeline-wrapper")!;
      Object.defineProperty(lane, "getBoundingClientRect", { value: () => ({ left: 0, top: 0, right: 900, bottom: 100, width: 900, height: 100, x: 0, y: 0, toJSON() {} }) });
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 500, clientY: 30 })));
      await act(async () => lane.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, button: 0, clientX: 500, clientY: 30 })));
      expect(apply).not.toHaveBeenCalled();
      await act(async () => root.unmount()); host.remove();
    });

    it("maps the velocity stem hit target from the chart viewport origin", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 60, velocity: 72 }])}
        busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false} sampleRate={48_000}
        tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const lane = host.querySelector<HTMLElement>(".velocity-timeline-wrapper")!;
      Object.defineProperty(lane, "getBoundingClientRect", { value: () => ({ left: 0, top: 0, right: 900, bottom: 100, width: 900, height: 100, x: 0, y: 0, toJSON() {} }) });
      // The chart viewport starts at the time origin; its value axis is outside it.
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 0, clientY: 40 })));
      expect(host.querySelector(".velocity-bar.selected")).not.toBeNull();
      await act(async () => root.unmount()); host.remove();
    });

    it("keeps committed velocity values when CommandBus rejects a drag", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const apply = vi.fn(() => false);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 127, velocity: 72 }])}
        busy={false} onApplyBatch={apply} playheadSample={0} playing={false} sampleRate={48_000}
        tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const noteElement = host.querySelector<HTMLElement>(".grid-note")!;
      const initialColor = noteElement.style.backgroundColor;
      const lane = host.querySelector<HTMLElement>(".velocity-timeline-wrapper")!;
      Object.defineProperty(lane, "getBoundingClientRect", { value: () => ({ left: 0, top: 0, right: 900, bottom: 100, width: 900, height: 100, x: 0, y: 0, toJSON() {} }) });
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 0, clientY: 40 })));
      await act(async () => lane.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, buttons: 1, clientX: 0, clientY: 30 })));
      expect(noteElement.style.backgroundColor).not.toBe(initialColor);
      await act(async () => lane.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, button: 0, clientX: 0, clientY: 30 })));
      expect(noteElement.style.backgroundColor).toBe(initialColor);
      expect(apply).toHaveBeenCalledTimes(1);
      expect(host.querySelector(".piano-ux-velocity-lane .piano-expression-lane-heading output")?.textContent).toBe("72");
      expect(host.querySelector<HTMLElement>(".velocity-bar")?.style.height).toBe(`${(72 / 127) * 100}%`);
      await act(async () => root.unmount()); host.remove();
    });

    it("does not route an already-prevented key event into piano shortcuts", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([])} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      const event = new KeyboardEvent("keydown", { key: "v", bubbles: true, cancelable: true });
      event.preventDefault();
      await act(async () => editor.dispatchEvent(event));
      expect(host.querySelector(".piano-roll-workspace")?.getAttribute("aria-label")).toContain("(Draw)");
      await act(async () => root.unmount()); host.remove();
    });

    it("copies and pastes selected controller events through CommandBus", async () => {
      const clip = makeMidiClip([]);
      if (clip.content.type === "midi") {
        clip.content.value.local_start = TICKS_PER_QUARTER;
        clip.content.value.events = [{ at: TICKS_PER_QUARTER, channel: 0, kind: { kind: "pitch_bend", value: 8192 } }];
      }
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host); const apply = vi.fn();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={clip} busy={false}
        onApplyBatch={apply} playheadSample={0} playing={false} sampleRate={48_000} tempoBpm={120}
        tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}} /></I18nProvider>));
      const lane = host.querySelector<HTMLElement>(".cc-timeline-wrapper")!;
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 0, clientY: 26 })));
      const editor = host.querySelector<HTMLElement>(".piano-roll-container")!;
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "c", ctrlKey: true, bubbles: true, cancelable: true })));
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "x", ctrlKey: true, bubbles: true, cancelable: true })));
      expect(apply.mock.calls.at(-1)?.[0]).toMatchObject({
        label: "Delete MIDI Events",
        commands: [expect.objectContaining({ kind: "delete_midi_events" })],
      });
      await act(async () => editor.dispatchEvent(new KeyboardEvent("keydown", { key: "v", ctrlKey: true, bubbles: true, cancelable: true })));
      expect(apply).toHaveBeenCalledWith(expect.objectContaining({ commands: [expect.objectContaining({ kind: "add_midi_events" })] }));
      expect(apply.mock.calls.at(-1)?.[0].commands[0]).toMatchObject({
        kind: "add_midi_events", payload: { events: [{ at: TICKS_PER_QUARTER }] },
      });
      expect(apply.mock.calls.at(-1)?.[0].label).toBe("Paste MIDI data");
      await act(async () => root.unmount()); host.remove();
    });

    it("clears controller selection when an Undo replaces events with the same count", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const first = makeMidiClip([]);
      if (first.content.type === "midi") first.content.value.events = [{ at: 0, channel: 0, kind: { kind: "pitch_bend", value: 8192 } }];
      const props = { busy: false, onApplyBatch: () => {}, playheadSample: 0, playing: false, sampleRate: 48_000,
        tempoBpm: 120, tempoChanges: [], snapMode: "off" as const, onSnapModeChange: () => {} };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={first} {...props} /></I18nProvider>));
      const lane = host.querySelector<HTMLElement>(".cc-timeline-wrapper")!;
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 0, clientY: 26 })));
      expect(host.querySelector(".cc-event-node.selected")).not.toBeNull();
      const equivalent = makeMidiClip([]);
      if (equivalent.content.type === "midi") equivalent.content.value.events = [{ at: 0, channel: 0, kind: { kind: "pitch_bend", value: 8192 } }];
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={equivalent} {...props} /></I18nProvider>));
      expect(host.querySelector(".cc-event-node.selected")).not.toBeNull();
      const undone = makeMidiClip([]);
      if (undone.content.type === "midi") undone.content.value.events = [{ at: 0, channel: 0, kind: { kind: "pitch_bend", value: 4096 } }];
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={undone} {...props} /></I18nProvider>));
      expect(host.querySelector(".cc-event-node.selected")).toBeNull();
      await act(async () => root.unmount()); host.remove();
    });

    it("keeps a selected event after its own same-index value commit and edits raw values numerically", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const first = makeMidiClip([]);
      if (first.content.type === "midi") first.content.value.events = [{ at: 0, channel: 0, kind: { kind: "pitch_bend", value: 8192 } }];
      const apply = vi.fn();
      const props = { busy: false, onApplyBatch: apply, playheadSample: 0, playing: false, sampleRate: 48_000,
        tempoBpm: 120, tempoChanges: [], snapMode: "off" as const, onSnapModeChange: () => {} };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={first} {...props} /></I18nProvider>));
      const lane = host.querySelector<HTMLElement>(".cc-timeline-wrapper")!;
      Object.defineProperty(lane, "getBoundingClientRect", { value: () => ({ left: 0, top: 0, right: 900, bottom: 82, width: 900, height: 82, x: 0, y: 0, toJSON() {} }) });
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 0, clientY: 26 })));
      expect(host.querySelector(".cc-event-node.selected")).not.toBeNull();
      await act(async () => lane.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, buttons: 1, clientX: 0, clientY: 20 })));
      await act(async () => lane.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, button: 0, clientX: 0, clientY: 20 })));
      expect(apply.mock.calls[0]?.[0].commands).toContainEqual(expect.objectContaining({
        kind: "set_midi_event_value", payload: { clip: "clip-1", index: 0, value: yToMidiValue(20, "pitch_bend", 52) },
      }));

      const updated = makeMidiClip([]);
      const newValue = yToMidiValue(20, "pitch_bend", 52);
      if (updated.content.type === "midi") updated.content.value.events = [{ at: 0, channel: 0, kind: { kind: "pitch_bend", value: newValue } }];
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={updated} {...props} /></I18nProvider>));
      expect(host.querySelector(".cc-event-node.selected")).not.toBeNull();
      expect(host.querySelector(".piano-pitch-current")?.textContent).toBe(`raw ${newValue}`);
      expect(host.querySelector<HTMLInputElement>(".piano-event-value-input")?.value).toBe(String(newValue));

      const input = host.querySelector<HTMLInputElement>(".piano-event-value-input")!;
      const nativeValueSetter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
      input.focus();
      nativeValueSetter.call(input, "13000");
      await act(async () => input.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText", data: "13000" })));
      const beforeCancel = apply.mock.calls.length;
      await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })));
      expect(apply.mock.calls.length).toBe(beforeCancel);
      expect(input.value).toBe(String(newValue));
      input.focus();
      nativeValueSetter.call(input, "12000");
      await act(async () => input.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText", data: "12000" })));
      expect(input.value).toBe("12000");
      await act(async () => input.blur());
      expect(apply.mock.calls.at(-1)?.[0].commands).toContainEqual(expect.objectContaining({
        kind: "set_midi_event_value", payload: { clip: "clip-1", index: 0, value: 12000 },
      }));
      await act(async () => root.unmount()); host.remove();
    });

    it("clears event selection after an external reorder", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host);
      const first = makeMidiClip([]);
      const events = [
        { at: 0, channel: 0, kind: { kind: "pitch_bend" as const, value: 8192 } },
        { at: TICKS_PER_QUARTER, channel: 0, kind: { kind: "pitch_bend" as const, value: 4096 } },
      ];
      if (first.content.type === "midi") first.content.value.events = events;
      const props = { busy: false, onApplyBatch: () => {}, playheadSample: 0, playing: false, sampleRate: 48_000,
        tempoBpm: 120, tempoChanges: [], snapMode: "off" as const, onSnapModeChange: () => {} };
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={first} {...props} /></I18nProvider>));
      const lane = host.querySelector<HTMLElement>(".cc-timeline-wrapper")!;
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 0, clientY: 26 })));
      expect(host.querySelector(".cc-event-node.selected")).not.toBeNull();
      const reordered = makeMidiClip([]);
      if (reordered.content.type === "midi") reordered.content.value.events = [...events].reverse();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll clip={reordered} {...props} /></I18nProvider>));
      expect(host.querySelector(".cc-event-node.selected")).toBeNull();
      await act(async () => root.unmount()); host.remove();
    });

    it("preserves chord velocity differences during relative lane drags", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host); const apply = vi.fn();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([
          { start: 0, len: DEFAULT_NOTE_LEN, key: 64, velocity: 60 },
          { start: 0, len: DEFAULT_NOTE_LEN, key: 60, velocity: 90 },
        ])} busy={false} onApplyBatch={apply} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const lane = host.querySelector<HTMLElement>(".velocity-timeline-wrapper")!;
      Object.defineProperty(lane, "getBoundingClientRect", { value: () => ({ left: 0, top: 0, right: 900, bottom: 100, width: 900, height: 100, x: 0, y: 0, toJSON() {} }) });
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 1, clientY: 80 })));
      await act(async () => lane.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, buttons: 1, clientX: 1, clientY: 70 })));
      const previewHeights = [...host.querySelectorAll<HTMLElement>(".velocity-bar")].map((bar) => Number.parseFloat(bar.style.height));
      expect(previewHeights[1] - previewHeights[0]).toBeCloseTo((30 / 127) * 100, 1);
      await act(async () => lane.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, button: 0, clientX: 1, clientY: 70 })));
      const velocityCommands = apply.mock.calls.at(-1)?.[0].commands.filter((command: Command) => command.kind === "set_note_velocity");
      expect(velocityCommands).toHaveLength(2);
      if (velocityCommands?.length === 2) expect(velocityCommands[0].payload.velocity - velocityCommands[1].payload.velocity).toBe(-30);
      await act(async () => root.unmount()); host.remove();
    });

    it("bases velocity drag on the newly selected chord, not the previous selection", async () => {
      const host = document.createElement("div"); document.body.append(host);
      const root = createRoot(host); const apply = vi.fn();
      const notes = [
        { start: 0, len: DEFAULT_NOTE_LEN, key: 60, velocity: 70 },
        { start: 0, len: DEFAULT_NOTE_LEN, key: 64, velocity: 90 },
        { start: TICKS_PER_QUARTER, len: DEFAULT_NOTE_LEN, key: 67, velocity: 127 },
      ];
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip(notes)} busy={false} onApplyBatch={apply} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const area = host.querySelector<HTMLElement>(".grid-notes-area")!;
      const noteNodes = [...host.querySelectorAll<HTMLElement>(".grid-note")];
      const clickNote = async (noteNode: HTMLElement, shiftKey = false) => {
        const x = Number.parseFloat(noteNode.style.left) + 2;
        const y = Number.parseFloat(noteNode.style.top) + 2;
        await act(async () => area.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: x, clientY: y, shiftKey })));
        await act(async () => area.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, button: 0, clientX: x, clientY: y, shiftKey })));
      };
      await clickNote(noteNodes[0]!);
      await clickNote(noteNodes[2]!, true);
      expect(host.querySelectorAll(".grid-note.selected")).toHaveLength(2);

      const lane = host.querySelector<HTMLElement>(".velocity-timeline-wrapper")!;
      Object.defineProperty(lane, "getBoundingClientRect", { value: () => ({ left: 0, top: 0, right: 900, bottom: 100, width: 900, height: 100, x: 0, y: 0, toJSON() {} }) });
      await act(async () => lane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 1, clientY: 80 })));
      await act(async () => lane.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, buttons: 1, clientX: 1, clientY: 70 })));
      const previewHeights = [...host.querySelectorAll<HTMLElement>(".velocity-bar")].map((bar) => Number.parseFloat(bar.style.height));
      expect(previewHeights[0]).toBeGreaterThan((70 / 127) * 100);
      expect(previewHeights[1]).toBeGreaterThan((90 / 127) * 100);
      expect(previewHeights[2]).toBeCloseTo((127 / 127) * 100, 1);
      await act(async () => lane.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, button: 0, clientX: 1, clientY: 70 })));
      const velocityCommands = apply.mock.calls.at(-1)?.[0].commands.filter((command: Command) => command.kind === "set_note_velocity");
      expect(velocityCommands).toHaveLength(2);
      await act(async () => root.unmount()); host.remove();
    });

    it("keeps destructive timeline shortcuts in the piano editor after toolbar focus", async () => {
      const clip = makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 60, velocity: 96 }]);
      const host = document.createElement("div");
      document.body.append(host);
      const root = createRoot(host);
      const onApplyBatch = vi.fn();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={clip} busy={false} onApplyBatch={onApplyBatch} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="1/16" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const toolbarButton = host.querySelector<HTMLButtonElement>(".piano-tool-selector button")!;
      const escapedEditor = vi.fn();
      document.body.addEventListener("keydown", escapedEditor);
      toolbarButton.focus();
      const duplicate = new KeyboardEvent("keydown", { key: "d", metaKey: true, bubbles: true, cancelable: true });
      await act(async () => toolbarButton.dispatchEvent(duplicate));
      expect(duplicate.defaultPrevented).toBe(true);
      expect(escapedEditor).not.toHaveBeenCalled();
      document.body.removeEventListener("keydown", escapedEditor);
      expect(onApplyBatch).not.toHaveBeenCalled();

      const velocityLane = host.querySelector<HTMLElement>(".velocity-timeline-wrapper")!;
      await act(async () => velocityLane.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 })));
      expect(document.activeElement).toBe(host.querySelector(".piano-roll-workspace"));
      await act(async () => root.unmount());
      host.remove();
    });
  });

  describe("Snapping logic", () => {
    it("returns correct snap ticks for various modes", () => {
      expect(getSnapTicks("bar")).toBe(TICKS_PER_QUARTER * 4);
      expect(getSnapTicks("beat")).toBe(TICKS_PER_QUARTER);
      expect(getSnapTicks("auto")).toBe(TICKS_PER_QUARTER / 4);
      expect(getSnapTicks("1/16")).toBe(TICKS_PER_QUARTER / 4);
      expect(getSnapTicks("off")).toBe(1);
    });

    it("snaps ticks correctly according to snap mode", () => {
      const snapMode = "1/4"; // 960,000 ticks
      // Near middle
      expect(snapTick(400_000, snapMode, true)).toBe(0);
      expect(snapTick(500_000, snapMode, true)).toBe(960_000);
      expect(snapTick(1_400_000, snapMode, true)).toBe(960_000);

      // If useSnap is false (e.g. Alt key pressed)
      expect(snapTick(500_000, snapMode, false)).toBe(500_000);
    });
  });

  describe("Note drawing", () => {
    it("deletes only the double-clicked note through an undoable batch", async () => {
      const note = { start: 0, len: DEFAULT_NOTE_LEN, key: 60, velocity: 96 };
      const host = document.createElement("div");
      document.body.append(host);
      const root = createRoot(host);
      const onApplyBatch = vi.fn();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={makeMidiClip([note])} busy={false} onApplyBatch={onApplyBatch} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="1/16" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const grid = host.querySelector<HTMLElement>(".grid-notes-area")!;
      const renderedNote = host.querySelector<HTMLElement>(".grid-note")!;
      await act(async () => grid.dispatchEvent(new MouseEvent("dblclick", {
        bubbles: true, button: 0, clientX: 5, clientY: parseFloat(renderedNote.style.top) + 5,
      })));
      expect(onApplyBatch).toHaveBeenCalledWith(expect.objectContaining({ commands: [{ kind: "delete_notes", payload: { clip: "clip-1", notes: [note] } }] }));
      await act(async () => root.unmount());
    });
    it("shows the pencil tool and lets a drag set the new note length", async () => {
      const clip = makeMidiClip([]);
      const host = document.createElement("div");
      document.body.append(host);
      const root = createRoot(host);
      const onApplyBatch = vi.fn();
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={clip} busy={false} onApplyBatch={onApplyBatch} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="1/16" onSnapModeChange={() => {}}
      /></I18nProvider>));

      const grid = host.querySelector<HTMLElement>(".grid-notes-area")!;
      expect(grid.classList.contains("piano-draw-mode")).toBe(true);
      const workspace = host.querySelector<HTMLElement>(".piano-roll-workspace")!;
      await act(async () => workspace.dispatchEvent(new KeyboardEvent("keydown", { key: "v", bubbles: true, cancelable: true })));
      expect(grid.classList.contains("piano-draw-mode")).toBe(false);
      await act(async () => workspace.dispatchEvent(new KeyboardEvent("keydown", { key: "d", bubbles: true, cancelable: true })));
      expect(grid.classList.contains("piano-draw-mode")).toBe(true);
      await act(async () => grid.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0, clientX: 0, clientY: 1000 })));
      await act(async () => grid.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, buttons: 1, clientX: 100, clientY: 1000 })));
      await act(async () => grid.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, button: 0, clientX: 100, clientY: 1000 })));

      const added = onApplyBatch.mock.calls[0]?.[0];
      expect(added?.commands[0]).toMatchObject({
        kind: "add_notes",
        payload: { notes: [{ start: 0, len: 720_000, velocity: 96 }] },
      });
      await act(async () => root.unmount());
      host.remove();
    });

    it("creates a snapped note at the clicked pitch", () => {
      const note = createMidiNoteAtGridPosition(
        52,
        keyToY(64, 20) + 5,
        100,
        20,
        "1/8",
        true,
        480_000,
        TICKS_PER_QUARTER * 4,
      );

      expect(note).toEqual({
        start: 480_000,
        len: 480_000,
        key: 64,
        velocity: 96,
      });
    });

    it("keeps drawn notes inside the MIDI clip and clamps the pitch", () => {
      const clipLength = TICKS_PER_QUARTER;
      const note = createMidiNoteAtGridPosition(
        10_000,
        -100,
        100,
        20,
        "off",
        false,
        DEFAULT_NOTE_LEN,
        clipLength,
      );

      expect(note?.key).toBe(127);
      expect((note?.start ?? 0) + (note?.len ?? 0)).toBe(clipLength);
    });

    it("does not create a note for an empty clip extent", () => {
      expect(createMidiNoteAtGridPosition(0, 0, 100, 20, "1/16", true, DEFAULT_NOTE_LEN, 0)).toBeNull();
    });
  });

  describe("Initial vertical scroll", () => {
    it("centers high-register notes when a clip is opened", () => {
      const notes: MidiNote[] = [{ start: 0, len: DEFAULT_NOTE_LEN, key: 108, velocity: 96 }];
      expect(getPianoRollInitialScrollTop(notes, 24, 240, 128 * 24)).toBe(348);
    });

    it("centers low-register notes when a clip is opened", () => {
      const notes: MidiNote[] = [{ start: 0, len: DEFAULT_NOTE_LEN, key: 12, velocity: 96 }];
      expect(getPianoRollInitialScrollTop(notes, 24, 240, 128 * 24)).toBe(2652);
    });

    it("falls back to C4 when a clip has no notes", () => {
      expect(getPianoRollInitialScrollTop([], 24, 240, 128 * 24)).toBe(1500);
    });

    it("auto-scrolls only when the opened clip changes", async () => {
      const initialClip = makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 96, velocity: 96 }], "clip-high");
      const nextClip = makeMidiClip([{ start: 0, len: DEFAULT_NOTE_LEN, key: 24, velocity: 96 }], "clip-low");
      const container = document.createElement("div");
      document.body.appendChild(container);
      const root = createRoot(container);
      const scrollTops: number[] = [];
      const originalScrollTop = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollTop");
      const originalClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
      const originalScrollHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollHeight");

      Object.defineProperty(HTMLElement.prototype, "clientHeight", {
        configurable: true,
        get() {
          return 240;
        },
      });
      Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
        configurable: true,
        get() {
          return 128 * 24;
        },
      });
      Object.defineProperty(HTMLElement.prototype, "scrollTop", {
        configurable: true,
        get() {
          return (this as HTMLElement).dataset.scrollTop ? Number((this as HTMLElement).dataset.scrollTop) : 0;
        },
        set(value: number) {
          (this as HTMLElement).dataset.scrollTop = String(value);
          if ((this as HTMLElement).classList.contains("piano-roll-workspace")) {
            scrollTops.push(value);
          }
        },
      });

      try {
        const render = (clip: ClipDetail) => (
          <I18nProvider initialLanguage="en">
            <PianoRoll
              clip={clip}
              busy={false}
              onApplyBatch={() => undefined}
              playheadSample={0}
              playing={false}
              sampleRate={48000}
              tempoBpm={120}
              tempoChanges={[]}
              snapMode="1/16"
              onSnapModeChange={() => undefined}
            />
          </I18nProvider>
        );

        await act(async () => {
          root.render(render(initialClip));
        });
        const workspace = container.querySelector<HTMLElement>(".piano-roll-workspace");
        expect(workspace).not.toBeNull();
        workspace!.scrollTop = 999;

        await act(async () => {
          root.render(render(initialClip));
        });
        expect(workspace!.scrollTop).toBe(999);

        await act(async () => {
          root.render(render(nextClip));
        });
        expect(workspace!.scrollTop).toBe(getPianoRollInitialScrollTop(
          [{ start: 0, len: DEFAULT_NOTE_LEN, key: 24, velocity: 96 }],
          18, // default vertical zoom
          240,
          128 * 24,
        ));
        expect(scrollTops).toHaveLength(3);
      } finally {
        if (originalScrollTop) {
          Object.defineProperty(HTMLElement.prototype, "scrollTop", originalScrollTop);
        } else {
          delete (HTMLElement.prototype as { scrollTop?: number }).scrollTop;
        }
        if (originalClientHeight) {
          Object.defineProperty(HTMLElement.prototype, "clientHeight", originalClientHeight);
        }
        if (originalScrollHeight) {
          Object.defineProperty(HTMLElement.prototype, "scrollHeight", originalScrollHeight);
        }
        await act(async () => root.unmount());
      }
    });

    it("fits the opened note range after viewport measurement and keeps the user's scroll on later resize", async () => {
      const host = document.createElement("div");
      document.body.append(host);
      const root = createRoot(host);
      const clip = makeMidiClip([
        { start: 0, len: DEFAULT_NOTE_LEN, key: 60, velocity: 90 },
        { start: TICKS_PER_QUARTER, len: DEFAULT_NOTE_LEN, key: 72, velocity: 90 },
      ]);
      await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
        clip={clip} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
        sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="off" onSnapModeChange={() => {}}
      /></I18nProvider>));
      const workspace = host.querySelector<HTMLElement>(".piano-roll-workspace")!;
      Object.defineProperty(workspace, "clientHeight", { configurable: true, value: 180 });
      Object.defineProperty(workspace, "scrollHeight", {
        configurable: true,
        get: () => Number.parseFloat(host.querySelector<HTMLElement>(".piano-roll-grid-wrapper")!.style.height),
      });
      await act(async () => window.dispatchEvent(new Event("resize")));

      const notes = Array.from(host.querySelectorAll<HTMLElement>(".grid-note"));
      const top = Math.min(...notes.map(note => Number.parseFloat(note.style.top)));
      const bottom = Math.max(...notes.map(note => Number.parseFloat(note.style.top) + Number.parseFloat(note.style.height)));
      expect(Number.parseFloat(notes[0]!.style.height)).toBeLessThan(18);
      expect(top).toBeGreaterThanOrEqual(workspace.scrollTop);
      expect(bottom).toBeLessThanOrEqual(workspace.scrollTop + workspace.clientHeight);

      workspace.scrollTop = 0;
      await act(async () => workspace.dispatchEvent(new Event("scroll", { bubbles: true })));
      Object.defineProperty(workspace, "clientHeight", { configurable: true, value: 240 });
      await act(async () => window.dispatchEvent(new Event("resize")));
      expect(workspace.scrollTop).toBe(0);
      await act(async () => root.unmount());
      host.remove();
    });
  });

  describe("Note selection and rubberband detection", () => {
    const testNotes: MidiNote[] = [
      { start: 0, len: 480_000, key: 60, velocity: 96 },
      { start: 480_000, len: 480_000, key: 62, velocity: 96 },
      { start: 960_000, len: 960_000, key: 64, velocity: 96 },
    ];

    it("determines if a note is selected correctly", () => {
      const noteToFind = testNotes[1];
      expect(isNoteSelected(noteToFind, [testNotes[0], testNotes[1]])).toBe(true);
      expect(isNoteSelected(noteToFind, [testNotes[0]])).toBe(false);
    });

    it("detects which notes lie inside rubberband rectangle", () => {
      // Rubberband from tick 100,000 to 500,000, keys 58 to 61
      // Note 0: start 0, len 480,000 (end 480k), key 60. Overlaps horizontally and vertically.
      // Note 1: start 480k, len 480k, key 62. Does not overlap vertically (key 62 vs max 61).
      const selected = getNotesInRubberband(
        testNotes,
        100_000,
        500_000,
        58,
        61
      );
      expect(selected).toHaveLength(1);
      expect(selected[0].key).toBe(60);

      // Rubberband spanning all notes horizontally, keys 50 to 70
      const selectedAll = getNotesInRubberband(
        testNotes,
        0,
        2_000_000,
        50,
        70
      );
      expect(selectedAll).toHaveLength(3);
    });
  });

  describe("Black/White keys", () => {
    it("correctly identifies black keys", () => {
      // C (60) is white, C# (61) is black, D (62) is white
      expect(isBlackKey(60)).toBe(false);
      expect(isBlackKey(61)).toBe(true);
      expect(isBlackKey(62)).toBe(false);
      expect(isBlackKey(63)).toBe(true); // D#
      expect(isBlackKey(64)).toBe(false); // E
      expect(isBlackKey(65)).toBe(false); // F
      expect(isBlackKey(66)).toBe(true); // F#
    });
  });

  describe("MIDI Value to Y and Y to MIDI Value conversions", () => {
    it("converts pitch bend values correctly", () => {
      const height = 120;
      expect(midiValueToY(0, "pitch_bend", height)).toBe(height);
      expect(midiValueToY(16383, "pitch_bend", height)).toBe(0);
      expect(midiValueToY(8192, "pitch_bend", height)).toBeCloseTo(height / 2, 0);

      expect(yToMidiValue(height, "pitch_bend", height)).toBe(0);
      expect(yToMidiValue(0, "pitch_bend", height)).toBe(16383);
      expect(yToMidiValue(height / 2, "pitch_bend", height)).toBe(8192);
    });

    it("converts CC/Pressure values correctly", () => {
      const height = 100;
      expect(midiValueToY(0, "control_change", height)).toBe(height);
      expect(midiValueToY(127, "control_change", height)).toBe(0);

      expect(yToMidiValue(height, "control_change", height)).toBe(0);
      expect(yToMidiValue(0, "control_change", height)).toBe(127);
    });
  });
});


describe("MIDI channel identity and Program Change", () => {
  it("keeps overlapping notes on different channels independently selectable", () => {
    const first = { start: 0, len: 960000, key: 60, velocity: 100, channel: 0 };
    expect(isNoteSelected({ ...first, channel: 1 }, [first])).toBe(false);
    const { channel: _channel, ...legacy } = first;
    expect(isNoteSelected(legacy, [first])).toBe(true);
  });
  it("maps program numbers over the complete 0 to 127 range", () => {
    expect(yToMidiValue(0, "program_change", 100)).toBe(127);
    expect(yToMidiValue(100, "program_change", 100)).toBe(0);
    expect(midiValueToY(64, "program_change", 100)).toBeCloseTo(100 - 64 / 127 * 100);
  });
});

describe("Piano roll UX helpers", () => {
  it("keeps the content under the pointer fixed when zooming", () => {
    // pointer 100px into the viewport, 60px sticky keyboard, scrolled 200px: grid x = 240
    const next = anchoredScrollOffset(200, 100, 2, 60);
    expect(next + 100 - 60).toBeCloseTo(240 * 2);
    expect(anchoredScrollOffset(0, 0, 0.5)).toBe(0);
    expect(clampZoom(5000, PIANO_ZOOM_X_RANGE)).toBe(1000);
  });

  it("distinguishes note body from the resize edge", () => {
    const note = { start: 0, len: TICKS_PER_QUARTER, key: 60 };
    const y = keyToY(60, 20) + 5;
    expect(noteHitZone(note, 20, y, 100, 20)).toBe("body");
    expect(noteHitZone(note, 95, y, 100, 20)).toBe("resize");
    expect(noteHitZone(note, 150, y, 100, 20)).toBe("none");
  });

  it("labels toolbar groups, exposes toggles and shows an empty-state hint", async () => {
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    await act(async () => root.render(<I18nProvider initialLanguage="en"><PianoRoll
      clip={makeMidiClip([])} busy={false} onApplyBatch={() => {}} playheadSample={0} playing={false}
      sampleRate={48_000} tempoBpm={120} tempoChanges={[]} snapMode="1/16" onSnapModeChange={() => {}}
    /></I18nProvider>));
    const snap = host.querySelector<HTMLSelectElement>('select[aria-label="Snap grid size"]')!;
    expect(snap.title).toContain("Snap");
    expect(snap.value).toBe("1/16");
    expect(snap.querySelector('option[value="auto"]')?.textContent).toBe("Auto · 1/16");
    expect(snap.querySelector('option[value="off"]')).not.toBeNull();
    expect(host.querySelector('button[aria-label="Snap"]')).toBeNull();
    expect(host.querySelector('.piano-roll-workspace')?.getAttribute('title')).toContain('Alt + wheel');
    expect(host.querySelector(".piano-empty-hint")).not.toBeNull();
    // The opened viewport centers on C4 and renders only its visible keyboard rows.
    const labels = [...host.querySelectorAll(".keyboard-key .key-label")].map((n) => n.textContent);
    expect(labels).toContain("C4");
    expect(labels).toHaveLength(1);
    await act(async () => root.unmount());
    host.remove();
  });
});
