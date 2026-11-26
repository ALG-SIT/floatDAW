// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LoopLibrary, type LoopLibraryProps } from "./LoopLibrary";
import { I18nProvider } from "../i18n";
import type { LoopEntry } from "../types";
import { invoke } from "@tauri-apps/api/core";
import { subscribeLoopDrag } from "../loopDrag";
import type { FileDragEvent } from "../fileDrop";
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function makeEntries(count: number): LoopEntry[] {
  return Array.from({ length: count }, (_, i) => ({
    id: `loop-${i + 1}`,
    name: `Loop ${i + 1}`,
    path: `/audio/loops/loop-${i + 1}.wav`,
    folder: "/audio/loops",
    tags: [`tag-${i + 1}`, "electronic"],
  }));
}

describe("LoopLibrary", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
  });

  async function renderLibrary(props: Partial<LoopLibraryProps> = {}) {
    const defaultProps: LoopLibraryProps = {
      entries: [],
      query: "",
      playingPreview: null,
      onPreview: vi.fn(),
      ...props,
    };

    await act(async () => {
      root.render(
        <I18nProvider>
          <LoopLibrary {...defaultProps} />
        </I18nProvider>
      );
    });

    return defaultProps;
  }

  it("offers audition but no add button on a loop row", async () => {
    await renderLibrary({ entries: makeEntries(1) });
    expect(container.querySelector(".loop-entry-play")).not.toBeNull();
    expect(container.querySelector(".loop-entry-add")).toBeNull();
  });

  it("switches the visible results by registered folder", async () => {
    const [first, second] = makeEntries(2);
    await renderLibrary({ entries: [{ ...first, folder: "/packs/Jazz Kit" }, { ...second, folder: "/packs/Misc" }] });
    const misc = [...container.querySelectorAll("button")].find(button => button.textContent === "Misc");
    expect(misc).toBeDefined();
    await act(async () => { misc!.click(); });
    expect(misc?.getAttribute("aria-pressed")).toBe("true");
    expect([...container.querySelectorAll(".loop-entry-name")].map(row => row.textContent)).toEqual([second.name]);
  });

  async function openFilters(label = "Tempo") {
    const toggle = container.querySelector<HTMLButtonElement>(`.loop-quick-filters button[aria-label="${label}"]`);
    expect(toggle).not.toBeNull();
    await act(async () => { toggle!.click(); });
  }

  function pressKind(label: string) {
    const chip = [...container.querySelectorAll<HTMLButtonElement>(".loop-quick-filters button")].find(button => button.textContent === label);
    expect(chip).toBeDefined();
    chip!.click();
  }

  function pressSegment(groupLabel: string, label: string) {
    const group = container.querySelector(`[role="group"][aria-label="${groupLabel}"]`);
    const button = [...(group?.querySelectorAll("button") ?? [])].find(item => item.textContent === label);
    expect(button, `${groupLabel}/${label}`).toBeDefined();
    button!.click();
  }

  function setInput(selector: string, value: string) {
    const input = container.querySelector(selector) as HTMLInputElement;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    setter.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  }

  function pointer(target: Element, type: string, x: number, y: number) {
    const event = new MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0 });
    Object.defineProperties(event, { pointerId: { value: 1 }, isPrimary: { value: true } });
    target.dispatchEvent(event);
  }

  it("drags a loop row to the timeline as a loop drag and swallows the release click", async () => {
    const props = await renderLibrary({ entries: makeEntries(2) });
    const events: FileDragEvent[] = [];
    const unsubscribe = subscribeLoopDrag(event => events.push(event));
    const row = container.querySelectorAll(".loop-entry")[1] as HTMLElement;
    const waveform = row.querySelector(".loop-waveform") as HTMLElement;
    await act(async () => {
      pointer(waveform, "pointerdown", 10, 10);
      pointer(waveform, "pointermove", 12, 11); // below the threshold: still a click
    });
    expect(events).toEqual([]);
    await act(async () => {
      pointer(waveform, "pointermove", 60, 40);
      pointer(waveform, "pointermove", 400, 120);
    });
    expect(document.querySelector(".loop-drag-ghost")?.textContent).toBe("Loop 2");
    expect(row.classList.contains("is-dragging")).toBe(true);
    await act(async () => {
      pointer(waveform, "pointerup", 400, 120);
      waveform.click();
    });
    expect(events).toEqual([
      { type: "enter", paths: ["/audio/loops/loop-2.wav"], name: "Loop 2", x: 60, y: 40 },
      { type: "over", x: 400, y: 120 },
      { type: "drop", paths: ["/audio/loops/loop-2.wav"], x: 400, y: 120 },
    ]);
    expect(props.onPreview).not.toHaveBeenCalled();
    expect(document.querySelector(".loop-drag-ghost")).toBeNull();
    // A plain click afterwards previews again.
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); waveform.click(); });
    expect(props.onPreview).toHaveBeenCalledWith("/audio/loops/loop-2.wav");
    unsubscribe();
  });

  it("cancels a loop drag with Escape and ignores presses on the row buttons", async () => {
    await renderLibrary({ entries: makeEntries(1) });
    const events: FileDragEvent[] = [];
    const unsubscribe = subscribeLoopDrag(event => events.push(event));
    const row = container.querySelector(".loop-entry") as HTMLElement;
    await act(async () => {
      const play = row.querySelector(".loop-entry-play") as HTMLElement;
      pointer(play, "pointerdown", 0, 0);
      pointer(play, "pointermove", 100, 100);
      pointer(play, "pointerup", 100, 100);
    });
    expect(events).toEqual([]);
    const name = row.querySelector(".loop-entry-name") as HTMLElement;
    await act(async () => {
      pointer(name, "pointerdown", 0, 0);
      pointer(name, "pointermove", 50, 0);
    });
    await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(events.map(event => event.type)).toEqual(["enter", "leave"]);
    expect(document.querySelector(".loop-drag-ghost")).toBeNull();
    unsubscribe();
  });

  it("provides localized structured musical filters without changing the App callback", async () => {
    await renderLibrary({ entries: makeEntries(2) });
    expect(container.querySelector('.loop-quick-filters button[aria-label="Tempo"]')?.getAttribute("aria-expanded")).toBe("false");
    await openFilters();
    expect(container.querySelector('input[aria-label="Minimum BPM"]')).not.toBeNull();
    await openFilters("Key");
    expect(container.querySelector('select[aria-label="Key tonic"]')).not.toBeNull();
    expect(container.textContent).not.toMatch(/Musical filters|candidates \(audio embedding\)/);
  });

  it("renders filter labels in Japanese", async () => {
    await act(async () => {
      root.render(<I18nProvider initialLanguage="ja"><LoopLibrary entries={makeEntries(1)} query="" playingPreview={null} onPreview={vi.fn()} /></I18nProvider>);
    });
    await openFilters("ジャンル");
    expect(container.textContent).toContain("ワンショット");
    expect(container.textContent).toContain("エレクトロニック（候補）");
  });

  it("validates the BPM range locally and never sends a reversed range", async () => {
    vi.useFakeTimers();
    vi.mocked(invoke).mockResolvedValue({ results: [] });
    try {
      await renderLibrary({ entries: makeEntries(2) });
      await openFilters();
      await act(async () => { setInput('input[aria-label="Minimum BPM"]', "150"); setInput('input[aria-label="Maximum BPM"]', "120"); });
      await act(async () => { await vi.advanceTimersByTimeAsync(400); });
      expect(container.querySelector(".loop-filter-error")?.textContent).toContain("between 40 and 300");
      expect(container.querySelector('input[aria-label="Minimum BPM"]')?.getAttribute("aria-invalid")).toBe("true");
      expect(vi.mocked(invoke).mock.calls.some(([, args]) => (args as { filters?: { bpm_min?: number } } | undefined)?.filters?.bpm_min !== undefined)).toBe(false);
      await act(async () => { setInput('input[aria-label="Minimum BPM"]', "90"); });
      await act(async () => { await vi.advanceTimersByTimeAsync(400); });
      expect(container.querySelector(".loop-filter-error")).toBeNull();
      expect(invoke).toHaveBeenCalledWith("search_loop_library", { query: "", limit: 300, filters: { bpm_min: 90, bpm_max: 120 } });
    } finally { vi.useRealTimers(); vi.mocked(invoke).mockReset(); }
  });

  it("toggles type chips directly and clears structured filters", async () => {
    await renderLibrary({ entries: makeEntries(2) });
    await act(async () => { pressKind("Loop"); });
    expect(container.querySelector('.loop-quick-filters button[aria-pressed="true"]')?.textContent).toBe("Loop");
    await act(async () => { pressKind("One-shot"); });
    expect(container.querySelector('.loop-quick-filters button[aria-pressed="true"]')?.textContent).toBe("One-shot");
    await act(async () => { pressKind("One-shot"); });
    expect(container.querySelector('.loop-quick-filters button[aria-pressed="true"]')).toBeNull();
    await openFilters("Key");
    await act(async () => { pressSegment("Key mode", "Minor"); });
    await act(async () => { container.querySelector<HTMLButtonElement>(".loop-filter-clear")!.click(); });
    expect(container.querySelector(".loop-filter-clear")).toBeNull();
  });

  it("sends empty-text kind constraints to the backend and renders uncertain metadata", async () => {
    vi.useFakeTimers();
    const result = { ...makeEntries(1)[0], score: 0, semantic: false, analysis: { musical: {
      analyzer_version: 1, source: "estimated", sample_kind: { value: "loop", basis: "regular_onsets", confidence: "tentative" },
      tempo_candidates: [{ bpm: 120, relation: "onset_interval", periodicity: 1, source: "estimated" }, { bpm: 60, relation: "half_time", periodicity: 1, source: "estimated" }],
      key_candidates: [], key_basis: "no_stable_tonal_evidence", analyzed_seconds: 8, truncated: true,
    } } };
    vi.mocked(invoke).mockResolvedValue({ results: [result] });
    try {
      const legacySearch = vi.fn();
      await renderLibrary({ entries: makeEntries(2), onSemanticSearch: legacySearch });
      await act(async () => { pressKind("Loop"); });
      await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      expect(invoke).toHaveBeenCalledWith("search_loop_library", { query: "", limit: 300, filters: { sample_kind: "loop" } });
      expect(legacySearch).not.toHaveBeenCalled();
      expect(container.querySelectorAll(".loop-entry")).toHaveLength(1);
      // Missing values occupy their own slot, and estimates keep their analysis provenance.
      const tokens = [...container.querySelectorAll(".loop-entry-fact")].map(token => token.textContent);
      expect(tokens).toEqual(["120 BPM", "—", "Loop", "—"]);
      expect(container.querySelector(".loop-entry-fact.is-type")?.getAttribute("title")).toContain("regular_onsets");
      expect(container.querySelector(".loop-entry-fact.is-stated")).toBeNull();
    } finally { vi.useRealTimers(); vi.mocked(invoke).mockReset(); }
  });

  it("keeps folder registration out of the loop browser", async () => {
    await renderLibrary({ entries: [] });

    const emptyState = container.querySelector(".loop-library-empty");
    expect(emptyState).not.toBeNull();
    expect(emptyState?.tagName).toBe("P");
    expect(container.querySelector(".loop-library-folders")).toBeNull();

    expect(container.querySelectorAll(".loop-entry").length).toBe(0);
    expect(container.querySelector(".loop-library-pages")).toBeNull();
  });

  it("renders no-match state when query matches nothing", async () => {
    const entries = makeEntries(5);
    await renderLibrary({ entries, query: "nonexistent_query" });

    const noMatchEl = container.querySelector(".loop-library-empty.loop-library-no-match");
    expect(noMatchEl).not.toBeNull();
    expect(noMatchEl?.textContent).toContain("No results in this category.");

    expect(container.querySelectorAll(".loop-entry").length).toBe(0);
    expect(container.querySelector(".loop-library-pages")).toBeNull();
  });

  it("automatically appends the next batch near the scroll end and keeps loop controls usable", async () => {
    const entries = makeEntries(65);
    const onPreview = vi.fn();
    await renderLibrary({ entries, onPreview });

    const scrollRegion = container.querySelector(".loop-library") as HTMLDivElement;
    expect(scrollRegion.getAttribute("role")).toBe("region");
    expect(scrollRegion.tabIndex).toBe(0);
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(50);
    expect(container.textContent).toContain("Loop 1");
    expect(container.textContent).toContain("Loop 50");
    expect(container.textContent).not.toContain("Loop 51");
    await act(async () => {
      Object.defineProperties(scrollRegion, {
        scrollHeight: { configurable: true, value: 1200 },
        clientHeight: { configurable: true, value: 220 },
      });
      scrollRegion.scrollTop = 1000;
      scrollRegion.dispatchEvent(new Event("scroll"));
    });

    const allEntries = container.querySelectorAll(".loop-entry");
    expect(allEntries).toHaveLength(65);
    expect(container.textContent).toContain("Loop 51");
    expect(container.textContent).toContain("Loop 65");
    expect(container.querySelector(".loop-library-pages")).toBeNull();
    expect(container.textContent).toContain("All 65 loops loaded.");

    // Audition the 51st item (Loop 51)
    const loop51Article = allEntries[50];
    expect(loop51Article.textContent).toContain("Loop 51");
    const playBtn = loop51Article.querySelector(".loop-entry-play") as HTMLButtonElement;
    expect(playBtn).not.toBeNull();

    await act(async () => {
      playBtn.click();
    });

    expect(onPreview).toHaveBeenCalledWith("/audio/loops/loop-51.wav");
  });

  it("searches across all entries via global query and finds items from later pages", async () => {
    const entries = makeEntries(65);
    const onPreview = vi.fn();

    // Search by name for an item that would normally be on page 2
    await renderLibrary({ entries, query: "Loop 55", onPreview });

    const rendered = container.querySelectorAll(".loop-entry");
    expect(rendered.length).toBe(1);
    expect(rendered[0].textContent).toContain("Loop 55");
    expect(container.querySelector(".loop-library-pages")).toBeNull();

    // Audition the matched item
    const playBtn = rendered[0].querySelector(".loop-entry-play") as HTMLButtonElement;
    await act(async () => {
      playBtn.click();
    });
    expect(onPreview).toHaveBeenCalledWith("/audio/loops/loop-55.wav");

    // Search by tag
    await renderLibrary({ entries, query: "tag-58" });
    const tagMatches = container.querySelectorAll(".loop-entry");
    expect(tagMatches.length).toBe(1);
    expect(tagMatches[0].textContent).toContain("Loop 58");

    // Search by path
    await renderLibrary({ entries, query: "loop-62.wav" });
    const pathMatch = container.querySelectorAll(".loop-entry");
    expect(pathMatch.length).toBe(1);
    expect(pathMatch[0].textContent).toContain("Loop 62");

    // Case-insensitive query
    await renderLibrary({ entries, query: "lOoP 60" });
    const caseMatch = container.querySelectorAll(".loop-entry");
    expect(caseMatch.length).toBe(1);
    expect(caseMatch[0].textContent).toContain("Loop 60");
  });

  it("resets the visible batch when the query changes", async () => {
    const entries = makeEntries(65);
    await renderLibrary({ entries, query: "" });
    await act(async () => {
      const scrollRegion = container.querySelector(".loop-library") as HTMLDivElement;
      Object.defineProperties(scrollRegion, {
        scrollHeight: { configurable: true, value: 1200 },
        clientHeight: { configurable: true, value: 220 },
      });
      scrollRegion.scrollTop = 1000;
      scrollRegion.dispatchEvent(new Event("scroll"));
    });
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(65);

    await renderLibrary({ entries, query: "Loop" });
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(50);
    expect(container.textContent).toContain("Loop 1");
    expect(container.textContent).not.toContain("Loop 51");
    expect(container.textContent).toContain("Showing 50 of 65. Scroll to load more.");
    expect((container.querySelector(".loop-library") as HTMLDivElement).scrollTop).toBe(0);
  });

  it("loads semantic results beyond the initial batch with repeated scrolls", async () => {
    const entries = makeEntries(65).map((entry, index) => ({
      ...entry,
      score: 1 - index / 100,
      semantic: true,
      analysis: null,
    }));
    await renderLibrary({ entries: makeEntries(1), query: "ambient", semanticResults: entries });
    const scrollRegion = container.querySelector(".loop-library") as HTMLDivElement;
    Object.defineProperties(scrollRegion, {
      scrollHeight: { configurable: true, value: 1200 },
      clientHeight: { configurable: true, value: 220 },
    });
    await act(async () => {
      scrollRegion.scrollTop = 1000;
      scrollRegion.dispatchEvent(new Event("scroll"));
      scrollRegion.dispatchEvent(new Event("scroll"));
    });
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(65);
    expect(container.textContent).toContain("All 65 loops loaded.");
  });

  it("resumes loading at the current scroll end when refresh becomes idle", async () => {
    const entries = makeEntries(65);
    await renderLibrary({ entries, refreshIndexBusy: true });
    const scrollRegion = container.querySelector(".loop-library") as HTMLDivElement;
    Object.defineProperties(scrollRegion, {
      scrollHeight: { configurable: true, value: 1200 },
      clientHeight: { configurable: true, value: 220 },
    });
    scrollRegion.scrollTop = 1000;
    await act(async () => scrollRegion.dispatchEvent(new Event("scroll")));
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(50);

    await renderLibrary({ entries, refreshIndexBusy: false });
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(65);
  });

  it("checks the scroll end again when the result set grows after a retry", async () => {
    await renderLibrary({ entries: makeEntries(50) });
    const scrollRegion = container.querySelector(".loop-library") as HTMLDivElement;
    Object.defineProperties(scrollRegion, {
      scrollHeight: { configurable: true, value: 1200 },
      clientHeight: { configurable: true, value: 220 },
    });
    scrollRegion.scrollTop = 1000;

    await renderLibrary({ entries: makeEntries(65) });
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(65);
  });

  it("fills a tall viewport after it becomes measurable and ignores a hidden zero-height viewport", async () => {
    await renderLibrary({ entries: makeEntries(65) });
    const scrollRegion = container.querySelector(".loop-library") as HTMLDivElement;
    Object.defineProperties(scrollRegion, {
      scrollHeight: { configurable: true, value: 0 },
      clientHeight: { configurable: true, value: 0 },
    });
    await act(async () => window.dispatchEvent(new Event("resize")));
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(50);

    Object.defineProperties(scrollRegion, {
      scrollHeight: { configurable: true, value: 600 },
      clientHeight: { configurable: true, value: 800 },
    });
    await act(async () => window.dispatchEvent(new Event("resize")));
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(65);
  });

  it("handles preview callback and shows play/stop icon correctly", async () => {
    const entries = makeEntries(2);
    const onPreview = vi.fn();

    // Not playing
    await renderLibrary({ entries, playingPreview: null, onPreview });
    const firstArticle = container.querySelector(".loop-entry") as HTMLElement;
    const previewBtn = firstArticle.querySelectorAll("button")[0];

    const playIcon = previewBtn.querySelector('[data-icon="play"]');
    expect(playIcon).not.toBeNull();
    const stopIcon = previewBtn.querySelector('[data-icon="stop"]');
    expect(stopIcon).toBeNull();

    await act(async () => {
      previewBtn.click();
    });
    expect(onPreview).toHaveBeenCalledWith("/audio/loops/loop-1.wav");

    // Now playing first loop
    await renderLibrary({ entries, playingPreview: "/audio/loops/loop-1.wav", onPreview });
    const firstArticlePlaying = container.querySelector(".loop-entry") as HTMLElement;
    const previewBtnPlaying = firstArticlePlaying.querySelectorAll("button")[0];

    expect(previewBtnPlaying.querySelector('[data-icon="stop"]')).not.toBeNull();
    expect(previewBtnPlaying.querySelector('[data-icon="play"]')).toBeNull();
  });

  it("shows semantic results, auditions the selected source, and reports degraded search", async () => {
    const onPreview = vi.fn();
    const entry = makeEntries(1)[0];
    const semanticResult = {
      ...entry,
      name: "Dusty break",
      score: 0.91,
      semantic: false,
      analysis: { description: "2.0s, 16 kHz, punchy low drums" },
    };
    const props = await renderLibrary({
      entries: [entry],
      query: "dusty vinyl drums",
      semanticResults: [semanticResult],
      onSemanticSearch: vi.fn(),
      semanticSearchNotice: "Semantic search is unavailable offline.",
      onPreview,
    });
    await act(async () => new Promise((resolve) => setTimeout(resolve, 350)));

    expect(container.textContent).toContain("Dusty break");
    expect(container.textContent).toContain("punchy low drums");
    expect(container.textContent).toContain("Semantic search is unavailable offline.");
    const previewButton = container.querySelector(".loop-entry-play") as HTMLButtonElement;
    await act(async () => previewButton.click());
    expect(onPreview).toHaveBeenCalledWith(semanticResult.path);
    expect(props.onSemanticSearch).toHaveBeenCalledWith("dusty vinyl drums");
  });

  it("shows indexed semantic results when the local folder has no entries", async () => {
    const entry = {
      ...makeEntries(1)[0],
      name: "Newly indexed ambient loop",
      score: 0.94,
      semantic: true,
      analysis: { description: "Warm pads with a slow attack" },
    };
    await renderLibrary({
      entries: [],
      query: "ambient texture",
      semanticResults: [entry],
      onSemanticSearch: vi.fn(),
    });

    expect(container.textContent).toContain("Newly indexed ambient loop");
    expect(container.textContent).toContain("Warm pads with a slow attack");
    expect(container.querySelector(".loop-library-empty")).toBeNull();
    expect(container.querySelectorAll(".loop-entry")).toHaveLength(1);
  });

  it("searches every query by sound and shows name matches until the ranking arrives", async () => {
    vi.useFakeTimers();
    try {
      const onSemanticSearch = vi.fn();
      const entries = makeEntries(3);
      await renderLibrary({ entries, query: "Loop 2", onSemanticSearch });
      expect(container.querySelector(".loop-library-search-mode button[aria-pressed]")).toBeNull();
      expect(container.querySelectorAll(".loop-entry")).toHaveLength(1);
      await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      expect(onSemanticSearch).toHaveBeenCalledWith("Loop 2");

      const ranked = [{ ...entries[2], score: 0.7, semantic: true, analysis: null }];
      await renderLibrary({ entries, query: "Loop 2", onSemanticSearch, semanticResults: ranked });
      expect(container.textContent).toContain("Loop 3");
      expect(container.textContent).not.toContain("Loop 2");
    } finally {
      vi.useRealTimers();
    }
  });

  it("re-ranks while loops are still being vectorized, waiting for a busy search", async () => {
    vi.useFakeTimers();
    try {
      const onSemanticSearch = vi.fn();
      const props = {
        entries: makeEntries(1),
        query: "ambient",
        semanticResults: [],
        semanticSearchPending: true,
        semanticSearchBusy: true,
        onSemanticSearch,
      };
      await renderLibrary(props);
      await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      expect(onSemanticSearch).toHaveBeenCalledTimes(1);

      await act(async () => { await vi.advanceTimersByTimeAsync(20_000); });
      expect(onSemanticSearch).toHaveBeenCalledTimes(1);

      await renderLibrary({ ...props, semanticSearchBusy: false });
      await act(async () => { await vi.advanceTimersByTimeAsync(9_999); });
      expect(onSemanticSearch).toHaveBeenCalledTimes(1);
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(onSemanticSearch).toHaveBeenCalledTimes(2);
      expect(onSemanticSearch).toHaveBeenLastCalledWith("ambient");
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows vectorization progress against every registered loop", async () => {
    vi.useFakeTimers();
    try {
      const status = {
        indexing: true,
        total: 4,
        embedded: 3,
        last_error: null,
        retry_pending: false,
        vectorization: { total: 10, processed: 4, embedded: 3, failed: 1 },
      };
      const onPollIndex = vi.fn().mockResolvedValue(status);
      await renderLibrary({ entries: makeEntries(2), onPollIndex, indexStatus: status });
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(onPollIndex).toHaveBeenCalledTimes(1);
      expect(container.textContent).toContain("Analyzing loop sounds: 4 / 10 (40%)");
      // Files that cannot be analyzed are still searchable by name; no warning row is shown.
      expect(container.textContent).not.toContain("could not be analyzed");
      expect((container.querySelector(".loop-library-progress progress") as HTMLProgressElement).value).toBe(4);
      await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
      expect(onPollIndex).toHaveBeenCalledTimes(2);

      const analyzing = { ...status, vectorization: { ...status.vectorization, phase: "analyzing" as const, phase_total: 8, phase_done: 2 } };
      await renderLibrary({ entries: makeEntries(2), onPollIndex, indexStatus: analyzing });
      expect(container.textContent).toContain("Analyzing loops: 2 / 8 (25%)");
      expect((container.querySelector(".loop-library-progress progress") as HTMLProgressElement).max).toBe(8);

      const done = { ...status, indexing: false, vectorization: { total: 10, processed: 10, embedded: 9, failed: 1 } };
      await renderLibrary({ entries: makeEntries(2), onPollIndex, indexStatus: done });
      expect(container.querySelector(".loop-library-progress")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not reserve idle space and shows that a search is running", async () => {
    await renderLibrary({ entries: makeEntries(1) });
    expect(container.querySelector(".loop-library-progress")).toBeNull();
    expect(container.querySelector(".loop-library-searching")).toBeNull();

    await renderLibrary({
      entries: makeEntries(1),
      query: "ambient",
      semanticSearchBusy: true,
    });
    expect(container.querySelector(".loop-library-progress")).toBeNull();
    expect(container.querySelector(".loop-library-searching")?.textContent).toContain("Searching loops");
    expect(container.querySelector(".loop-library")?.getAttribute("aria-busy")).toBe("true");
    // An empty name match while the sound search runs is not reported as "no results".
    expect(container.querySelector(".loop-library-no-match")).toBeNull();
  });

  it("keeps previous filtered results visible while a new filtered search runs", async () => {
    vi.useFakeTimers();
    const first = { ...makeEntries(1)[0], score: 0, semantic: false, analysis: null };
    let resolveSecond: (value: unknown) => void = () => undefined;
    let searches = 0;
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command !== "search_loop_library") return undefined;
      searches += 1;
      return searches === 1 ? { results: [first] } : new Promise(resolve => { resolveSecond = resolve; });
    });
    try {
      await renderLibrary({ entries: makeEntries(2) });
      await act(async () => { pressKind("Loop"); });
      await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      expect(container.querySelectorAll(".loop-entry")).toHaveLength(1);
      await openFilters("Key");
      await act(async () => { pressSegment("Key mode", "Minor"); });
      await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      expect(container.querySelector(".loop-library-no-match")).toBeNull();
      expect(container.querySelector(".loop-library-results.is-stale .loop-entry")).not.toBeNull();
      expect(container.querySelector(".loop-library-searching")).not.toBeNull();
      await act(async () => { resolveSecond({ results: [] }); });
      expect(container.querySelector(".loop-library-no-match")).not.toBeNull();
      expect(container.querySelector(".loop-library-searching")).toBeNull();
    } finally { vi.useRealTimers(); vi.mocked(invoke).mockReset(); }
  });

  it("marks values stated in the file name as facts, not estimates", async () => {
    vi.useFakeTimers();
    const result = { ...makeEntries(1)[0], score: 0, semantic: false, analysis: { musical: {
      analyzer_version: 2, source: "estimated", sample_kind: { value: "loop", basis: "filename", confidence: "tentative" },
      tempo_candidates: [{ bpm: 138, relation: "stated", periodicity: 1, source: "filename" }],
      key_candidates: [{ tonic: 2, mode: "minor", correlation: 1, source: "filename" }], key_basis: "filename", analyzed_seconds: 8, truncated: false,
    } } };
    vi.mocked(invoke).mockResolvedValue({ results: [result] });
    try {
      await renderLibrary({ entries: makeEntries(2) });
      await act(async () => { pressKind("Loop"); });
      await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      const stated = [...container.querySelectorAll(".loop-entry-fact.is-stated")].map(token => token.textContent);
      expect(stated).toEqual(["138 BPM", "Dm", "Loop"]);
    } finally { vi.useRealTimers(); vi.mocked(invoke).mockReset(); }
  });

  it("does not expose a reload or refresh button", async () => {
    await renderLibrary({ entries: [] });
    expect(Array.from(container.querySelectorAll("button")).some((button) =>
      /refresh|reload/i.test(`${button.getAttribute("aria-label")} ${button.title}`),
    )).toBe(false);
  });
});
