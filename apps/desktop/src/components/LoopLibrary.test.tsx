// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LoopLibrary, type LoopLibraryProps } from "./LoopLibrary";
import { I18nProvider } from "../i18n";
import type { LoopEntry } from "../types";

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
      onImport: vi.fn(),
      onChooseFolder: vi.fn(),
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

  it("renders empty state when entries is empty and triggers onChooseFolder", async () => {
    const onChooseFolder = vi.fn();
    await renderLibrary({ entries: [], onChooseFolder });

    const emptyBtn = container.querySelector(".loop-library-empty") as HTMLButtonElement;
    expect(emptyBtn).not.toBeNull();
    expect(emptyBtn.tagName).toBe("BUTTON");
    expect(emptyBtn.textContent).toContain("Choose a folder");

    await act(async () => {
      emptyBtn.click();
    });
    expect(onChooseFolder).toHaveBeenCalledTimes(1);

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

  it("paginates 65 items into 2 pages (max 50 per DOM) and triggers onImport for 51st item on page 2", async () => {
    const entries = makeEntries(65);
    const onImport = vi.fn();
    await renderLibrary({ entries, onImport });

    // Page 1: exactly 50 items
    const page1Entries = container.querySelectorAll(".loop-entry");
    expect(page1Entries.length).toBe(50);
    expect(container.textContent).toContain("Loop 1");
    expect(container.textContent).toContain("Loop 50");
    expect(container.textContent).not.toContain("Loop 51");

    // Pagination info
    const nav = container.querySelector(".loop-library-pages") as HTMLElement;
    expect(nav).not.toBeNull();
    expect(nav.textContent).toContain("1 / 2 · 65");

    const buttons = nav.querySelectorAll("button");
    expect(buttons.length).toBe(2);
    const prevBtn = buttons[0];
    const nextBtn = buttons[1];
    expect(prevBtn.disabled).toBe(true);
    expect(nextBtn.disabled).toBe(false);

    // Navigate to Page 2
    await act(async () => {
      nextBtn.click();
    });

    // Page 2: remaining 15 items
    const page2Entries = container.querySelectorAll(".loop-entry");
    expect(page2Entries.length).toBe(15);
    expect(container.textContent).toContain("Loop 51");
    expect(container.textContent).toContain("Loop 65");
    expect(container.textContent).not.toContain("Loop 1");
    expect(nav.textContent).toContain("2 / 2 · 65");

    expect(prevBtn.disabled).toBe(false);
    expect(nextBtn.disabled).toBe(true);

    // Import the 51st item (Loop 51)
    const loop51Article = page2Entries[0];
    expect(loop51Article.textContent).toContain("Loop 51");
    const importBtn = loop51Article.querySelectorAll("button")[1]; // second button is add/import
    expect(importBtn).not.toBeNull();

    await act(async () => {
      importBtn.click();
    });

    expect(onImport).toHaveBeenCalledWith("/audio/loops/loop-51.wav");
  });

  it("searches across all entries via global query and finds items from later pages", async () => {
    const entries = makeEntries(65);
    const onImport = vi.fn();

    // Search by name for an item that would normally be on page 2
    await renderLibrary({ entries, query: "Loop 55", onImport });

    const rendered = container.querySelectorAll(".loop-entry");
    expect(rendered.length).toBe(1);
    expect(rendered[0].textContent).toContain("Loop 55");
    // totalPages is 1 for single match -> no pagination controls needed
    expect(container.querySelector(".loop-library-pages")).toBeNull();

    // Import the matched item
    const importBtn = rendered[0].querySelectorAll("button")[1];
    await act(async () => {
      importBtn.click();
    });
    expect(onImport).toHaveBeenCalledWith("/audio/loops/loop-55.wav");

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

  it("resets page to 1 when query changes", async () => {
    const entries = makeEntries(65);
    await renderLibrary({ entries, query: "" });

    // Move to page 2
    const nextBtn = container.querySelectorAll(".loop-library-pages button")[1] as HTMLButtonElement;
    await act(async () => {
      nextBtn.click();
    });
    expect(container.textContent).toContain("2 / 2 · 65");
    expect(container.textContent).toContain("Loop 51");

    // Now change query to "Loop" (matches all 65)
    await renderLibrary({ entries, query: "Loop" });

    // Page must reset to 1
    expect(container.textContent).toContain("1 / 2 · 65");
    expect(container.textContent).toContain("Loop 1");
    expect(container.textContent).not.toContain("Loop 51");
  });

  it("clamps page when entries are reduced so page does not become empty", async () => {
    const entries65 = makeEntries(65);
    await renderLibrary({ entries: entries65, query: "" });

    // Navigate to page 2 (showing loops 51-65)
    const nextBtn = container.querySelectorAll(".loop-library-pages button")[1] as HTMLButtonElement;
    await act(async () => {
      nextBtn.click();
    });
    expect(container.textContent).toContain("2 / 2 · 65");
    expect(container.textContent).toContain("Loop 51");

    // Reduce entries to 55 (totalPages remains 2, but count reduced)
    const entries55 = makeEntries(55);
    await renderLibrary({ entries: entries55, query: "" });
    expect(container.textContent).toContain("2 / 2 · 55");
    expect(container.querySelectorAll(".loop-entry").length).toBe(5);
    expect(container.textContent).toContain("Loop 51");
    expect(container.textContent).toContain("Loop 55");

    // Reduce entries to 30 (totalPages becomes 1)
    const entries30 = makeEntries(30);
    await renderLibrary({ entries: entries30, query: "" });

    // Clamped to page 1, exactly 30 entries rendered (not empty!)
    expect(container.querySelectorAll(".loop-entry").length).toBe(30);
    expect(container.textContent).toContain("Loop 1");
    expect(container.textContent).toContain("Loop 30");

    // Also test 120 -> page 3 -> reduce to 65 -> clamped to page 2
    const entries120 = makeEntries(120);
    await renderLibrary({ entries: entries120, query: "" });
    const navButtons = () => container.querySelectorAll(".loop-library-pages button");
    // Go to page 2, then page 3
    await act(async () => {
      (navButtons()[1] as HTMLButtonElement).click();
    });
    await act(async () => {
      (navButtons()[1] as HTMLButtonElement).click();
    });
    expect(container.textContent).toContain("3 / 3 · 120");

    // Reduce to 65 entries: should clamp to page 2 of 2
    await renderLibrary({ entries: entries65, query: "" });
    expect(container.textContent).toContain("2 / 2 · 65");
    expect(container.querySelectorAll(".loop-entry").length).toBe(15);
    expect(container.textContent).toContain("Loop 51");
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

  it("shows semantic results, imports the selected source, and reports degraded search", async () => {
    const onImport = vi.fn();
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
      onImport,
    });
    await act(async () => new Promise((resolve) => setTimeout(resolve, 350)));

    expect(container.textContent).toContain("Dusty break");
    expect(container.textContent).toContain("punchy low drums");
    expect(container.textContent).toContain("Semantic search is unavailable offline.");
    const importButton = container.querySelector(".loop-entry button:last-child") as HTMLButtonElement;
    await act(async () => importButton.click());
    expect(onImport).toHaveBeenCalledWith(semanticResult.path);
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
      expect(container.textContent).toContain("1 files could not be analyzed");
      expect((container.querySelector(".loop-library-progress progress") as HTMLProgressElement).value).toBe(4);
      await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
      expect(onPollIndex).toHaveBeenCalledTimes(2);

      const done = { ...status, indexing: false, vectorization: { total: 10, processed: 10, embedded: 9, failed: 1 } };
      await renderLibrary({ entries: makeEntries(2), onPollIndex, indexStatus: done });
      expect(container.querySelector(".loop-library-progress")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("exposes a refresh-index action and disables it while refresh is pending", async () => {
    const onRefreshIndex = vi.fn();
    const props = {
      entries: [],
      query: "",
      onRefreshIndex,
      refreshIndexBusy: false,
    };
    await renderLibrary(props);
    const refreshButton = Array.from(container.querySelectorAll("button"))
      .find((button) => button.getAttribute("aria-label") === "Refresh loops") as HTMLButtonElement;
    expect(refreshButton).toBeTruthy();
    expect(refreshButton.disabled).toBe(false);
    await act(async () => { refreshButton.click(); });
    expect(onRefreshIndex).toHaveBeenCalledTimes(1);

    await renderLibrary({ ...props, refreshIndexBusy: true });
    expect(Array.from(container.querySelectorAll("button"))
      .find((button) => button.getAttribute("aria-label") === "Refresh loops")?.disabled).toBe(true);
  });
});
