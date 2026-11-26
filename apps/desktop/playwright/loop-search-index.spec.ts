import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type {} from "../src/remoteBackend";
declare global { interface Window { __musicalRequests?: unknown[] } }
import { runNativeMenuCommand } from "./workspaceHelpers";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("musical filters browse empty text and show uncertain candidates", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const original = internals.invoke;
    const item = { id: "rhythm", name: "Rhythm sample", path: "/audio/loops/rhythm.wav", folder: "/audio/loops", tags: ["filename-tag"] };
    const requests: unknown[] = [];
    Object.assign(window, { __musicalRequests: requests });
    internals.invoke = async (command, args) => {
      if (command === "list_loop_library") return [item];
      if (command === "get_loop_library_index_status") return { indexing: false, total: 1, embedded: 0, last_error: null, retry_pending: false };
      if (command === "search_loop_library") {
        requests.push(args);
        return { results: [{ ...item, score: 0, semantic: false, analysis: { musical: {
          analyzer_version: 1, source: "estimated", sample_kind: { value: "loop", basis: "regular_onsets", confidence: "tentative" },
          tempo_candidates: [{ bpm: 120, relation: "onset_interval", periodicity: 1, source: "estimated" }, { bpm: 60, relation: "half_time", periodicity: 1, source: "estimated" }],
          key_candidates: [], key_basis: "no_stable_tonal_evidence", analyzed_seconds: 8, truncated: false,
        } } }], semantic_available: false };
      }
      return original(command, args);
    };
  });
  await openLoopBrowser(page);
  const type = page.getByRole("button", { name: "Loop", exact: true });
  await type.click();
  await expect(type).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".loop-entry-fact")).toHaveText(["120 BPM", "—", "Loop", "—"]);
  await expect.poll(() => page.evaluate(() => window.__musicalRequests)).toContainEqual({ query: "", limit: 300, filters: { sample_kind: "loop" } });
  await page.getByRole("button", { name: "Key", exact: true }).click();
  await page.getByLabel("Key tonic", { exact: true }).selectOption("0");
  await expect.poll(() => page.evaluate(() => window.__musicalRequests)).toContainEqual({ query: "", limit: 300, filters: { sample_kind: "loop", key_tonic: 0 } });
  await expect(page.locator(".loop-entry-facts")).toHaveCSS("white-space", "nowrap");
  await type.click();
  await expect.poll(() => page.evaluate(() => window.__musicalRequests)).toContainEqual({ query: "", limit: 300, filters: { key_tonic: 0 } });
  const screenshot = testInfo.outputPath("musical-filters.png");
  await page.screenshot({ path: screenshot });
  await testInfo.attach("musical-filters", { path: screenshot, contentType: "image/png" });
});

test("acoustic candidate filters disclose source and never display probabilities", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const original = internals.invoke;
    const item = { id: "candidate", name: "Filename rock", path: "/audio/loops/rock.wav", folder: "/audio/loops", tags: ["rock"] };
    Object.assign(window, { __musicalRequests: [] });
    internals.invoke = async (command, args) => {
      if (command === "list_loop_library") return [item];
      if (command === "read_audio_preview") {
        const wav = new ArrayBuffer(44 + 128000); // 8 seconds of mono 8 kHz PCM16.
        const header = new DataView(wav);
        const text = (offset: number, value: string) => [...value].forEach((c, i) => header.setUint8(offset + i, c.charCodeAt(0)));
        text(0, "RIFF"); header.setUint32(4, wav.byteLength - 8, true);
        text(8, "WAVEfmt "); header.setUint32(16, 16, true);
        header.setUint16(20, 1, true); header.setUint16(22, 1, true);
        header.setUint32(24, 8000, true); header.setUint32(28, 16000, true);
        header.setUint16(32, 2, true); header.setUint16(34, 16, true);
        text(36, "data"); header.setUint32(40, wav.byteLength - 44, true);
        return wav;
      }
      if (command === "search_loop_library") {
        window.__musicalRequests!.push(args);
        const filters = args?.filters as { genre?: string } | undefined;
        return { results: [{ ...item, score: 0, semantic: false, analysis: { acoustic_candidates: {
          status: filters?.genre === "unknown" ? "unknown" : "candidate", source: "audio_embedding",
          uncertainty_reason: filters?.genre === "unknown" ? "audio_embedding_missing" : "uncalibrated_fixed_taxonomy_ranking",
          genre: filters?.genre === "unknown" ? [] : [{ label: "jazz", similarity: 0.618 }],
          mood: filters?.genre === "unknown" ? [] : [{ label: "calm", similarity: 0.601 }],
        } } }] };
      }
      return original(command, args);
    };
  });
  await openLoopBrowser(page);
  await page.getByRole("button", { name: "Genre", exact: true }).click();
  const options = page.getByRole("group", { name: "Genre", exact: true });
  await options.getByRole("button", { name: "Jazz (candidate)", exact: true }).click();
  await expect(page.locator(".loop-filter-hint")).toHaveAttribute("title", /audio-embedding/);
  await expect.poll(() => page.evaluate(() => window.__musicalRequests)).toContainEqual({ query: "", limit: 300, filters: { genre: "jazz" } });
  const sound = page.locator(".loop-entry-fact.is-sound");
  await expect(sound).toHaveCount(0);
  await page.locator(".loop-entry-play").click();
  await expect(page.locator(".loop-entry.is-playing .loop-waveform")).toHaveCSS("height", "40px");
  await expect(sound.locator(".loop-sound-tag")).toHaveText(["Jazz (candidate)", "Calm (candidate)"]);
  await expect(sound).not.toContainText("%");
  await expect(sound).not.toHaveClass(/is-stated/);
  await expect(sound).toHaveAttribute("title", /similarity 0.618.*uncalibrated/);
  const screenshot = testInfo.outputPath("acoustic-candidates.png");
  await page.screenshot({ path: screenshot });
  await testInfo.attach("acoustic-candidates", { path: screenshot, contentType: "image/png" });
  await options.getByRole("button", { name: "Unknown", exact: true }).click();
  // Unknown candidates are omitted rather than repeated on every row.
  await expect(page.locator(".loop-entry-fact.is-sound")).toHaveCount(0);
  await expect(page.locator(".loop-entry")).toHaveCount(1);
});

async function installDeferredFolderAddFixture(page: Page) {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let searchCalls = 0;
    let statusCalls = 0;
    let settingsCalls = 0;
    let addCalls = 0;
    let rustRefreshRequests = 0;
    let uiRefreshCalls = 0;
    let folders = ["/audio/loops"];
    let releaseAdd: (() => void) | null = null;
    let releaseFirstSearch: (() => void) | null = null;
    const queries: string[] = [];
    const existingEntry = { id: "existing-pad", name: "Existing pad", path: "/audio/loops/existing-pad.wav", folder: "/audio/loops", tags: ["pads"] };
    const addedEntry = { id: "new-pack-pad", name: "New pack pad", path: "/audio/loops/new-pack/new-pad.wav", folder: "/audio/loops/new-pack", tags: ["pads"] };
    const staleResult = {
      ...existingEntry,
      id: "stale-pad-result",
      name: "Stale pads result",
      score: 0.7,
      semantic: true,
      analysis: { description: "This result must be discarded" },
    };
    const newResult = {
      ...addedEntry,
      id: "new-pack-semantic-result",
      score: 0.99,
      semantic: true,
      analysis: { description: "Found in the newly added folder" },
    };
    Object.assign(window, {
      __deferredFolderState: () => ({ searchCalls, statusCalls, settingsCalls, addCalls, rustRefreshRequests, uiRefreshCalls, queries: [...queries], folders: [...folders] }),
      __releaseDeferredFolderAdd: () => releaseAdd?.(),
      __releaseDeferredFolderSearch: () => releaseFirstSearch?.(),
    });
    internals.invoke = async (command, args) => {
      if (command === "get_app_settings") {
        settingsCalls += 1;
        const current = await invoke(command, args) as { library: { loop_folders: string[] }; [key: string]: unknown };
        return { ...current, library: { ...current.library, loop_folders: [...folders] } };
      }
      if (command === "list_loop_library") return [existingEntry];
      if (command === "get_loop_library_index_status") {
        statusCalls += 1;
        return { indexing: false, total: folders.length, embedded: folders.length, last_error: null, retry_pending: false, retry_after_seconds: null };
      }
      if (command === "add_loop_folder") {
        addCalls += 1;
        return await new Promise((resolve) => {
          releaseAdd = () => {
            folders = ["/audio/loops", "/audio/loops/new-pack"];
            rustRefreshRequests += 1;
            resolve([addedEntry]);
          };
        });
      }
      if (command === "refresh_loop_library_index") {
        uiRefreshCalls += 1;
        return { queued: true, indexing: false };
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        searchCalls += 1;
        queries.push(String(args?.query ?? ""));
        if (searchCalls === 1) {
          return await new Promise((resolve) => {
            releaseFirstSearch = () => resolve({ results: [staleResult], semantic_available: true, index: { indexing: false, retry_pending: false } });
          });
        }
        return { results: [newResult], semantic_available: true, index: { indexing: false, retry_pending: false } };
      }
      return invoke(command, args);
    };
  });
}

async function ensureBrowserVisible(page: Page) {
  const browser = page.locator(".browser-pane");
  if (!(await browser.isVisible())) await page.getByRole("button", { name: "Browser", exact: true }).click();
  await expect(browser).toBeVisible();
}

async function openLoopBrowser(page: Page) {
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
}

async function openLoopFolderSettings(page: Page) {
  await runNativeMenuCommand(page, "view.settings");
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
  await page.getByRole("tab", { name: "Loop library", exact: true }).click();
}

async function closeSettings(page: Page) {
  await page.getByRole("button", { name: "Close", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeHidden();
}

async function readDeferredFolderState(page: Page) {
  return page.evaluate(() => (window as Window & { __deferredFolderState: () => { searchCalls: number; statusCalls: number; settingsCalls: number; addCalls: number; rustRefreshRequests: number; uiRefreshCalls: number; queries: string[]; folders: string[] } }).__deferredFolderState());
}

test("semantic search shows local loop matches and a safe retry notice when embeddings are unavailable", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let searchCalls = 0;
    const localLoop = {
      id: "loop-local-rain",
      name: "Rain on Glass",
      path: "/audio/loops/rain-glass.wav",
      folder: "/audio/loops",
      tags: ["rain", "texture"],
    };
    Object.assign(window, { __unavailableLoopSearchCalls: () => searchCalls });
    internals.invoke = async (command, args) => {
      if (command === "list_loop_library") return [localLoop];
      if (command === "get_loop_library_index_status") {
        return { indexing: false, total: 1, embedded: 0, last_error: "not_available: private worker detail", retry_pending: true, retry_after_seconds: 300 };
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        searchCalls += 1;
        // The backend still returns lexical (name/path/tag) matches when the embedder is down.
        return {
          results: [{ ...localLoop, score: 0.4, semantic: false, similarity: null, lexical: 0.4, analysis: null }],
          semantic_available: false,
          degrade_code: "not_available",
          index: { indexing: false, last_error: "not_available: private worker detail", retry_pending: true, retry_after_seconds: 300 },
        };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("rain");

  await expect(page.getByText("Rain on Glass", { exact: true })).toBeVisible();
  await expect(page.getByText("Sound search is temporarily unavailable; showing filename and tag matches while the index retries.", { exact: true })).toBeVisible();
  await expect.poll(() => page.evaluate(() => (window as Window & { __unavailableLoopSearchCalls: () => number }).__unavailableLoopSearchCalls())).toBeGreaterThanOrEqual(1);
  await expect(page.getByText("private worker detail", { exact: true })).toHaveCount(0);
});

test("semantic Browser search keeps polling an available index until new loops appear", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let searchCalls = 0;
    const existingLoop = {
      id: "loop-existing",
      name: "Existing ambient bed",
      path: "/audio/loops/existing-ambient.wav",
      folder: "/audio/loops",
      tags: ["ambient"],
      score: 0.88,
      semantic: true,
      analysis: { description: "A soft ambient texture" },
    };
    const newlyIndexedLoop = {
      id: "loop-new",
      name: "Newly indexed glass pad",
      path: "/audio/loops/new-glass-pad.wav",
      folder: "/audio/loops",
      tags: ["ambient", "glass"],
      score: 0.97,
      semantic: true,
      analysis: { description: "Shimmering glass pad with a long tail" },
    };
    internals.invoke = async (command, args) => {
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        searchCalls += 1;
        Object.assign(window, { __loopSearchCalls: searchCalls });
        return searchCalls === 1
          ? { results: [existingLoop], semantic_available: true, index: { indexing: true } }
          : { results: [newlyIndexedLoop, existingLoop], semantic_available: true, index: { indexing: false } };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("ambient texture");

  await expect(page.getByText("Existing ambient bed", { exact: true })).toBeVisible();
  // The first result reports indexing, so the search repeats on the 10 s indexing interval.
  await expect.poll(() => page.evaluate(() => (window as Window & { __loopSearchCalls: number }).__loopSearchCalls), { timeout: 15_000 }).toBeGreaterThan(1);
  const indexedLoop = page.getByText("Newly indexed glass pad", { exact: true });
  await expect(indexedLoop).toBeVisible();
  // Descriptions no longer occupy a line in compact results; verify the new result's tooltip.
  await expect(indexedLoop).toHaveAttribute("title", /Shimmering glass pad with a long tail$/);
});

test("semantic search runs while the index is still building and reruns for loops that appear", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let searchCalls = 0;
    let statusCalls = 0;
    let indexDone = false;
    const searchIndexingFlags: boolean[] = [];
    Object.assign(window, { __indexStatusState: () => ({ searchCalls, statusCalls, searchIndexingFlags: [...searchIndexingFlags] }) });
    const result = {
      id: "loop-after-index-idle",
      name: "Result after index becomes idle",
      path: "/audio/loops/after-index.wav",
      folder: "/audio/loops",
      tags: ["ambient"],
      score: 0.95,
      semantic: true,
      analysis: { description: "Available after indexing finishes" },
    };
    internals.invoke = async (command, args) => {
      if (command === "get_loop_library_index_status") {
        statusCalls += 1;
        return indexDone
          ? { indexing: false, total: 10, embedded: 10, last_error: null, retry_pending: false, retry_after_seconds: null }
          : { indexing: true, total: 10, embedded: 8, last_error: null, retry_pending: false, retry_after_seconds: null };
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        searchCalls += 1;
        // Record whether the index was still building when this search was issued.
        searchIndexingFlags.push(!indexDone);
        if (searchCalls === 1) return { results: [], semantic_available: true, index: { indexing: true } };
        indexDone = true;
        return { results: [result], semantic_available: true, index: { indexing: false } };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("ambient");

  const readState = () => page.evaluate(() => (window as Window & { __indexStatusState: () => { searchCalls: number; statusCalls: number; searchIndexingFlags: boolean[] } }).__indexStatusState());
  // The first search is not held back by the building index.
  await expect.poll(async () => (await readState()).searchCalls).toBe(1);
  expect((await readState()).searchIndexingFlags).toEqual([true]);
  // While the index is building, the same query reruns on the 10 s interval and picks up the new loop.
  await expect(page.getByText("Result after index becomes idle", { exact: true })).toBeVisible({ timeout: 15_000 });
  const state = await readState();
  expect(state.searchCalls).toBe(2);
  expect(state.searchIndexingFlags).toEqual([true, true]);
  expect(state.statusCalls).toBeGreaterThanOrEqual(2);
});

test("search response retry_pending keeps showing cached matches and reruns the same query", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let searchCalls = 0;
    let statusCalls = 0;
    Object.assign(window, { __searchRetryState: () => ({ searchCalls, statusCalls }) });
    const temporaryResult = {
      id: "loop-retry-pending",
      name: "Cached semantic match",
      path: "/audio/loops/cached.wav",
      folder: "/audio/loops",
      tags: ["pads"],
      score: 0.81,
      semantic: true,
      analysis: { description: "Available while the index refreshes" },
    };
    const finalResult = {
      ...temporaryResult,
      id: "loop-retry-complete",
      name: "Match after index retry",
      path: "/audio/loops/refreshed.wav",
      score: 0.96,
      analysis: { description: "Found after the retry completed" },
    };
    internals.invoke = async (command, args) => {
      if (command === "get_loop_library_index_status") {
        statusCalls += 1;
        if (statusCalls === 2) return { indexing: false, total: 8, embedded: 7, last_error: "busy", retry_pending: true, retry_after_seconds: 1 };
        return { indexing: false, total: 8, embedded: 8, last_error: null, retry_pending: false, retry_after_seconds: null };
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        searchCalls += 1;
        return searchCalls === 1
          ? { results: [temporaryResult], semantic_available: true, index: { indexing: false, retry_pending: true, retry_after_seconds: 1 } }
          : { results: [finalResult], semantic_available: true, index: { indexing: false, retry_pending: false, retry_after_seconds: null } };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");

  await expect(page.getByText("Cached semantic match", { exact: true })).toBeVisible();
  const readState = () => page.evaluate(() => (window as Window & { __searchRetryState: () => { searchCalls: number; statusCalls: number } }).__searchRetryState());
  expect((await readState()).searchCalls).toBe(1);
  // A search that reports retry_pending keeps the query pending and reruns it on the 10 s interval.
  await expect(page.getByText("Match after index retry", { exact: true })).toBeVisible({ timeout: 15_000 });
  const state = await readState();
  expect(state.searchCalls).toBe(2);
});

test("adding a loop folder refreshes an already completed Browser query", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    const queries: string[] = [];
    let addCalls = 0;
    let rustRefreshRequests = 0;
    let uiRefreshCalls = 0;
    let folders = ["/audio/loops/new-pack"];
    const oldResult = {
      id: "loop-before-folder-add",
      name: "Existing loop result",
      path: "/audio/loops/existing.wav",
      folder: "/audio/loops",
      tags: ["pads"],
      score: 0.82,
      semantic: true,
      analysis: { description: "Already indexed" },
    };
    const newResult = {
      id: "loop-after-folder-add",
      name: "New loop from added folder",
      path: "/audio/loops/new-pack/new-pad.wav",
      folder: "/audio/loops/new-pack",
      tags: ["pads"],
      score: 0.97,
      semantic: true,
      analysis: { description: "Found after adding a folder" },
    };
    const addedEntry = {
      id: "new-pad-entry",
      name: "New pad",
      path: "/audio/loops/new-pack/new-pad.wav",
      folder: "/audio/loops/new-pack",
      tags: ["pads"],
    };
    Object.assign(window, { __addFolderSearchState: () => ({ queries: [...queries], addCalls, rustRefreshRequests, uiRefreshCalls }) });
    internals.invoke = async (command, args) => {
      if (command === "get_app_settings") {
        const current = await invoke(command, args) as { library: { loop_folders: string[] }; [key: string]: unknown };
        return { ...current, library: { loop_folders: [...folders] } };
      }
      if (command === "add_loop_folder") {
        addCalls += 1;
        rustRefreshRequests += 1;
        folders = ["/audio/loops", "/audio/loops/new-pack"];
        return [addedEntry];
      }
      if (command === "refresh_loop_library_index") {
        uiRefreshCalls += 1;
        return { queued: true, indexing: false };
      }
      if (command === "get_loop_library_index_status") return { indexing: false, total: 2, embedded: 2, last_error: null, retry_pending: false };
      if (command === "list_loop_library") return [addedEntry];
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        queries.push(String(args?.query ?? ""));
        return { results: [queries.length === 1 ? oldResult : newResult], semantic_available: true, index: { indexing: false } };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");
  await expect(page.getByText("Existing loop result", { exact: true })).toBeVisible();
  await openLoopFolderSettings(page);
  await page.getByRole("button", { name: "Add folder", exact: true }).click();

  await expect(page.getByText("New loop from added folder", { exact: true })).toBeVisible();
  await closeSettings(page);
  const state = await page.evaluate(() => (window as Window & { __addFolderSearchState: () => { queries: string[]; addCalls: number; rustRefreshRequests: number; uiRefreshCalls: number } }).__addFolderSearchState());
  expect(state.addCalls).toBe(1);
  expect(state.rustRefreshRequests).toBe(1);
  expect(state.uiRefreshCalls).toBe(0);
  expect(state.queries).toEqual(["pads", "pads"]);
});

test("cancelled or duplicate folder add preserves the current semantic results", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    const folders = ["/audio/loops"];
    let settingsCalls = 0;
    let addCalls = 0;
    let searchCalls = 0;
    let statusCalls = 0;
    let refreshCalls = 0;
    const entry = { id: "existing-loop", name: "Existing loop", path: "/audio/loops/existing.wav", folder: "/audio/loops", tags: ["pads"] };
    const semanticResult = {
      ...entry,
      name: "Preserved semantic match",
      score: 0.95,
      semantic: true,
      analysis: { description: "A retrieved loop that should remain visible" },
    };
    Object.assign(window, { __noOpFolderAddState: () => ({ settingsCalls, addCalls, searchCalls, statusCalls, refreshCalls }) });
    internals.invoke = async (command, args) => {
      if (command === "get_app_settings") {
        settingsCalls += 1;
        const current = await invoke(command, args) as { library: { loop_folders: string[] }; [key: string]: unknown };
        return { ...current, library: { ...current.library, loop_folders: [...folders] } };
      }
      if (command === "list_loop_library") return [entry];
      if (command === "add_loop_folder") {
        addCalls += 1;
        return [entry];
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        searchCalls += 1;
        return { results: [semanticResult], semantic_available: true, index: { indexing: false, retry_pending: false } };
      }
      if (command === "get_loop_library_index_status") {
        statusCalls += 1;
        return { indexing: false, total: 1, embedded: 1, last_error: null, retry_pending: false, retry_after_seconds: null };
      }
      if (command === "refresh_loop_library_index") {
        refreshCalls += 1;
        return { queued: true, indexing: false };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");
  await expect(page.getByText("Preserved semantic match", { exact: true })).toBeVisible();
  const readState = () => page.evaluate(() => (window as Window & { __noOpFolderAddState: () => { settingsCalls: number; addCalls: number; searchCalls: number; statusCalls: number; refreshCalls: number } }).__noOpFolderAddState());
  const before = await readState();

  await openLoopFolderSettings(page);
  await page.getByRole("button", { name: "Add folder", exact: true }).click();
  await expect.poll(async () => (await readState()).addCalls).toBe(1);
  await expect.poll(async () => (await readState()).settingsCalls).toBeGreaterThan(before.settingsCalls);
  await expect(page.getByText("Preserved semantic match", { exact: true })).toBeVisible();
  await closeSettings(page);

  const after = await readState();
  expect(after.searchCalls).toBe(before.searchCalls);
  expect(after.statusCalls).toBe(before.statusCalls);
  expect(after.refreshCalls).toBe(0);
});

test("adding a folder during an in-flight semantic search queues a fresh query behind it", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let searchCalls = 0;
    let statusCalls = 0;
    let addCalls = 0;
    let rustRefreshRequests = 0;
    let uiRefreshCalls = 0;
    let folders = ["/audio/loops"];
    let resolveFirstSearch: ((value: unknown) => void) | null = null;
    const queries: string[] = [];
    const newFolderEntry = {
      id: "new-folder-entry",
      name: "New pack pad",
      path: "/audio/loops/new-pack/new-pad.wav",
      folder: "/audio/loops/new-pack",
      tags: ["pads"],
    };
    const staleResult = {
      id: "stale-before-folder-add",
      name: "Stale result before folder add",
      path: "/audio/loops/stale.wav",
      folder: "/audio/loops",
      tags: ["pads"],
      score: 0.70,
      semantic: true,
      analysis: { description: "This result belongs to the invalidated request" },
    };
    const provisionalResult = {
      id: "provisional-during-index-retry",
      name: "Provisional result while index retries",
      path: "/audio/loops/provisional.wav",
      folder: "/audio/loops",
      tags: ["pads"],
      score: 0.81,
      semantic: true,
      analysis: { description: "Cached semantic result" },
    };
    const finalResult = {
      ...provisionalResult,
      id: "new-folder-final-result",
      name: "Result from newly added folder",
      path: "/audio/loops/new-pack/new-pad.wav",
      folder: "/audio/loops/new-pack",
      score: 0.98,
      analysis: { description: "Found after indexing the new folder" },
    };
    Object.assign(window, {
      __inFlightFolderAddState: () => ({ searchCalls, statusCalls, addCalls, rustRefreshRequests, uiRefreshCalls, queries, folders: [...folders] }),
      __releaseFirstFolderAddSearch: () => resolveFirstSearch?.({ results: [staleResult], semantic_available: true, index: { indexing: false, retry_pending: false } }),
    });
    internals.invoke = async (command, args) => {
      if (command === "get_app_settings") {
        const current = await invoke(command, args) as { library: { loop_folders: string[] }; [key: string]: unknown };
        return { ...current, library: { ...current.library, loop_folders: [...folders] } };
      }
      if (command === "get_loop_library_index_status") {
        statusCalls += 1;
        if (statusCalls === 3) return { indexing: false, total: 2, embedded: 1, last_error: "busy", retry_pending: true, retry_after_seconds: 1 };
        return { indexing: false, total: 2, embedded: 2, last_error: null, retry_pending: false, retry_after_seconds: null };
      }
      if (command === "list_loop_library") {
        return [{ id: "existing-pad", name: "Existing pad", path: "/audio/loops/existing-pad.wav", folder: "/audio/loops", tags: ["pads"] }];
      }
      if (command === "add_loop_folder") {
        addCalls += 1;
        rustRefreshRequests += 1;
        folders = ["/audio/loops", "/audio/loops/new-pack"];
        return [newFolderEntry];
      }
      if (command === "refresh_loop_library_index") {
        uiRefreshCalls += 1;
        return { queued: true, indexing: false };
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        searchCalls += 1;
        queries.push(String(args?.query ?? ""));
        if (searchCalls === 1) {
          return await new Promise((resolve) => { resolveFirstSearch = resolve; });
        }
        if (searchCalls === 2) {
          return { results: [provisionalResult], semantic_available: true, index: { indexing: false, retry_pending: true, retry_after_seconds: 1 } };
        }
        return { results: [finalResult], semantic_available: true, index: { indexing: false, retry_pending: false, retry_after_seconds: null } };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");

  const readState = () => page.evaluate(() => (window as Window & { __inFlightFolderAddState: () => { searchCalls: number; statusCalls: number; addCalls: number; rustRefreshRequests: number; uiRefreshCalls: number; queries: string[]; folders: string[] } }).__inFlightFolderAddState());
  await expect.poll(async () => (await readState()).searchCalls).toBe(1);
  await openLoopFolderSettings(page);
  await page.getByRole("button", { name: "Add folder", exact: true }).click();
  await closeSettings(page);
  await expect.poll(async () => (await readState()).statusCalls).toBeGreaterThanOrEqual(2);
  expect((await readState()).searchCalls).toBe(1);

  await page.evaluate(() => (window as Window & { __releaseFirstFolderAddSearch: () => void }).__releaseFirstFolderAddSearch());
  await expect(page.getByText("Stale result before folder add", { exact: true })).toHaveCount(0);
  await expect(page.getByText("Provisional result while index retries", { exact: true })).toBeVisible();
  expect((await readState()).searchCalls).toBe(2);
  await expect(page.getByText("Result from newly added folder", { exact: true })).toBeVisible({ timeout: 15_000 });

  const state = await readState();
  expect(state.searchCalls).toBe(3);
  expect(state.addCalls).toBe(1);
  expect(state.rustRefreshRequests).toBe(1);
  expect(state.uiRefreshCalls).toBe(0);
  expect(state.queries).toEqual(["pads", "pads", "pads"]);
  expect(state.folders).toEqual(["/audio/loops", "/audio/loops/new-pack"]);
  await expect(page.getByText("Stale result before folder add", { exact: true })).toHaveCount(0);
});

test("folder add resumes only the latest query when the search changes while the picker is open", async ({ page }) => {
  await installDeferredFolderAddFixture(page);
  await openLoopBrowser(page);
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");
  await expect.poll(async () => (await readDeferredFolderState(page)).searchCalls).toBe(1);

  await openLoopFolderSettings(page);
  await page.getByRole("button", { name: "Add folder", exact: true }).click();
  await expect.poll(async () => (await readDeferredFolderState(page)).addCalls).toBe(1);
  await closeSettings(page);
  const search = page.getByRole("searchbox", { name: "Search plugins, loops and project files" });
  await search.fill("kick");
  // The 300 ms debounce elapses while the first search is still in flight, so "kick" is queued.
  await page.waitForTimeout(350);
  expect((await readDeferredFolderState(page)).searchCalls).toBe(1);

  await page.evaluate(() => (window as Window & { __releaseDeferredFolderAdd: () => void }).__releaseDeferredFolderAdd());
  await expect.poll(async () => (await readDeferredFolderState(page)).rustRefreshRequests).toBe(1);
  expect((await readDeferredFolderState(page)).searchCalls).toBe(1);
  await page.evaluate(() => (window as Window & { __releaseDeferredFolderSearch: () => void }).__releaseDeferredFolderSearch());

  await expect(page.getByText("New pack pad", { exact: true })).toBeVisible();
  await expect(page.getByText("Stale pads result", { exact: true })).toHaveCount(0);
  const state = await readDeferredFolderState(page);
  expect(state.queries).toEqual(["pads", "kick"]);
  expect(state.rustRefreshRequests).toBe(1);
  expect(state.uiRefreshCalls).toBe(0);
});

test("folder add does not revive a queued search after the query is cleared", async ({ page }) => {
  await installDeferredFolderAddFixture(page);
  await openLoopBrowser(page);
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");
  await expect.poll(async () => (await readDeferredFolderState(page)).searchCalls).toBe(1);
  await openLoopFolderSettings(page);
  await page.getByRole("button", { name: "Add folder", exact: true }).click();
  await expect.poll(async () => (await readDeferredFolderState(page)).addCalls).toBe(1);
  await closeSettings(page);
  const settingsCallsBeforeCompletion = (await readDeferredFolderState(page)).settingsCalls;
  const search = page.getByRole("searchbox", { name: "Search plugins, loops and project files" });
  await search.fill("kick");
  await page.waitForTimeout(350);
  // Clearing the query is the only way to leave search now; the toggle is gone.
  await search.fill("");

  await page.evaluate(() => (window as Window & { __releaseDeferredFolderAdd: () => void }).__releaseDeferredFolderAdd());
  await expect.poll(async () => (await readDeferredFolderState(page)).settingsCalls).toBeGreaterThan(settingsCallsBeforeCompletion);
  await page.evaluate(() => (window as Window & { __releaseDeferredFolderSearch: () => void }).__releaseDeferredFolderSearch());
  await expect(page.getByText("Searching loops…", { exact: true })).toHaveCount(0);
  const state = await readDeferredFolderState(page);
  expect(state.searchCalls).toBe(1);
  expect(state.queries).toEqual(["pads"]);
});

test("folder add with an empty query clears queued search state without starting inference", async ({ page }) => {
  await installDeferredFolderAddFixture(page);
  await openLoopBrowser(page);
  const search = page.getByRole("searchbox", { name: "Search plugins, loops and project files" });
  await search.fill("pads");
  await expect.poll(async () => (await readDeferredFolderState(page)).searchCalls).toBe(1);
  await openLoopFolderSettings(page);
  await page.getByRole("button", { name: "Add folder", exact: true }).click();
  await expect.poll(async () => (await readDeferredFolderState(page)).addCalls).toBe(1);
  await closeSettings(page);
  await search.fill("kick");
  await page.waitForTimeout(350);
  await search.fill("");

  await page.evaluate(() => (window as Window & { __releaseDeferredFolderAdd: () => void }).__releaseDeferredFolderAdd());
  await expect(page.getByText("New pack pad", { exact: true })).toBeVisible();
  await page.evaluate(() => (window as Window & { __releaseDeferredFolderSearch: () => void }).__releaseDeferredFolderSearch());
  await expect(page.getByText("Searching loops…", { exact: true })).toHaveCount(0);
  const state = await readDeferredFolderState(page);
  expect(state.searchCalls).toBe(1);
  expect(state.queries).toEqual(["pads"]);
});

test("folder add does not resume semantic search after the Loops component unmounts", async ({ page }) => {
  await installDeferredFolderAddFixture(page);
  await openLoopBrowser(page);
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");
  await expect.poll(async () => (await readDeferredFolderState(page)).searchCalls).toBe(1);
  await openLoopFolderSettings(page);
  await page.getByRole("button", { name: "Add folder", exact: true }).click();
  await expect.poll(async () => (await readDeferredFolderState(page)).addCalls).toBe(1);
  await closeSettings(page);
  await page.getByRole("tab", { name: "Sections", exact: true }).click();

  await page.evaluate(() => (window as Window & { __releaseDeferredFolderAdd: () => void }).__releaseDeferredFolderAdd());
  await expect(page.getByRole("tabpanel", { name: "Sections" })).toBeVisible();
  await page.evaluate(() => (window as Window & { __releaseDeferredFolderSearch: () => void }).__releaseDeferredFolderSearch());
  const state = await readDeferredFolderState(page);
  expect(state.searchCalls).toBe(1);
  expect(state.queries).toEqual(["pads"]);
});

test("semantic Browser search retries after the shared embedding worker reports busy", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let searchCalls = 0;
    let statusCalls = 0;
    Object.assign(window, { __busyLoopSearchCalls: () => ({ searchCalls, statusCalls }) });
    const result = {
      id: "loop-after-busy",
      name: "Search result after worker freed",
      path: "/audio/loops/after-busy.wav",
      folder: "/audio/loops",
      tags: ["ambient"],
      score: 0.93,
      semantic: true,
      analysis: { description: "Found after another embedding task finished" },
    };
    internals.invoke = async (command, args) => {
      if (command === "get_loop_library_index_status") {
        statusCalls += 1;
        if (statusCalls === 3) return { indexing: true, total: 10, embedded: 8, last_error: null, retry_pending: false };
        return { indexing: false, total: 10, embedded: 8, last_error: null, retry_pending: false };
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        searchCalls += 1;
        return searchCalls < 3
          ? { query: String(args?.query ?? ""), results: [], semantic_available: true, degrade_code: "busy", index: { indexing: false } }
          : { query: String(args?.query ?? ""), results: [result], semantic_available: true, index: { indexing: false } };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("ambient");

  // Two busy answers each keep the query pending for one 10 s interval before the third search succeeds.
  await expect(page.getByText("Search result after worker freed", { exact: true })).toBeVisible({ timeout: 25_000 });
  const state = await page.evaluate(() => (window as Window & { __busyLoopSearchCalls: () => { searchCalls: number; statusCalls: number } }).__busyLoopSearchCalls());
  expect(state.searchCalls).toBe(3);
});

test("a query typed during an in-flight search runs after it and supersedes its results", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    const queries: string[] = [];
    Object.assign(window, { __loopSearchQueries: () => [...queries] });
    const olderResult = {
      id: "loop-older",
      name: "Older query result",
      path: "/audio/loops/older.wav",
      folder: "/audio/loops",
      tags: ["ambient"],
      score: 0.9,
      semantic: true,
      analysis: { description: "From the previous query" },
    };
    const latestResult = {
      id: "loop-latest",
      name: "Latest query result",
      path: "/audio/loops/latest.wav",
      folder: "/audio/loops",
      tags: ["rain"],
      score: 0.96,
      semantic: true,
      analysis: { description: "From the current query" },
    };
    internals.invoke = async (command, args) => {
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        const query = String(args?.query ?? "");
        queries.push(query);
        if (query === "older query") {
          return new Promise((resolve) => {
            Object.assign(window, {
              __releaseOlderLoopSearch: () => resolve({ results: [olderResult], semantic_available: true, index: { indexing: false } }),
            });
          });
        }
        return { results: [latestResult], semantic_available: true, index: { indexing: false } };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  const search = page.getByRole("searchbox", { name: "Search plugins, loops and project files" });
  await search.fill("older query");
  await expect.poll(() => page.evaluate(() => (window as Window & { __loopSearchQueries: () => string[] }).__loopSearchQueries())).toEqual(["older query"]);

  await search.fill("latest query");
  await page.waitForTimeout(350);
  expect(await page.evaluate(() => (window as Window & { __loopSearchQueries: () => string[] }).__loopSearchQueries())).toEqual(["older query"]);
  await expect(page.getByText("Searching loops…", { exact: true })).toBeVisible();

  await page.evaluate(() => (window as Window & { __releaseOlderLoopSearch: () => void }).__releaseOlderLoopSearch());
  await expect(page.getByText("Latest query result", { exact: true })).toBeVisible();
  expect(await page.evaluate(() => (window as Window & { __loopSearchQueries: () => string[] }).__loopSearchQueries()))
    .toEqual(["older query", "latest query"]);
  await expect(page.getByText("Older query result", { exact: true })).toHaveCount(0);
});

test("reports a loop index capacity limit even when cached semantic search still works", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    internals.invoke = async (command, args) => {
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        return {
          query: String(args?.query ?? ""),
          results: [],
          semantic_available: true,
          degrade_code: "index_capacity_exceeded",
          degrade_reason: "internal detail: /private/plugin-scan/index.json",
          index: { total: 100, embedded: 80, indexing: false, last_error: null },
        };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");

  await expect(page.getByText("Loop index capacity reached. Remove folders in Settings → Loop library, then choose Refresh loops. Audio files are not deleted.", { exact: true })).toBeVisible();
  await expect(page.getByText(/internal detail|private\/plugin-scan/)).toHaveCount(0);
});

test("keeps retrieved semantic results visible when a background index refresh fails", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    internals.invoke = async (command, args) => {
      if (command === "get_loop_library_index_status") {
        return {
          indexing: false,
          total: 1,
          embedded: 1,
          last_error: "index_refresh_failed: loop library refresh failed",
          retry_pending: true,
          retry_after_seconds: 30,
        };
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        return {
          results: [{
            id: "cached-semantic-loop",
            name: "Retrieved semantic result",
            path: "/audio/loops/retrieved.wav",
            folder: "/audio/loops",
            tags: ["pads"],
            score: 0.97,
            semantic: true,
            analysis: { description: "A warm pad loop" },
          }],
          semantic_available: true,
          index: { indexing: false, retry_pending: true, retry_after_seconds: 30 },
        };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");

  await expect(page.getByText("Retrieved semantic result", { exact: true })).toBeVisible();
  await expect(page.getByText("Loop index refresh failed. Retrying in the background; showing results already retrieved.", { exact: true })).toBeVisible();
});

test("automatic loop index updates repeat the current Browser query as vectorization progresses", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let searchCount = 0;
    const searchQueries: string[] = [];
    const initialResult = {
      id: "loop-before-refresh",
      name: "Before refresh",
      path: "/audio/loops/before.wav",
      folder: "/audio/loops",
      tags: ["pads"],
      score: 0.83,
      semantic: true,
      analysis: { description: "Previously indexed sound" },
    };
    const refreshedResult = {
      id: "loop-after-refresh",
      name: "After refresh",
      path: "/audio/loops/after.wav",
      folder: "/audio/loops",
      tags: ["pads"],
      score: 0.98,
      semantic: true,
      analysis: { description: "Newly indexed sound" },
    };
    Object.assign(window, { __loopRefreshState: () => ({ searchQueries: [...searchQueries] }) });
    internals.invoke = async (command, args) => {
      if (command === "list_loop_library") return [];
      if (command === "get_loop_library_index_status") {
        return {
          indexing: searchCount === 0,
          total: 10,
          embedded: searchCount === 0 ? 5 : 10,
          last_error: null,
          retry_pending: false,
        };
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        searchQueries.push(String(args?.query ?? ""));
        searchCount += 1;
        return {
          results: [searchCount === 1 ? initialResult : refreshedResult],
          semantic_available: true,
          index: { indexing: searchCount === 1 },
        };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  const search = page.getByRole("searchbox", { name: "Search plugins, loops and project files" });
  await search.fill("pads");
  await expect(page.getByText("Before refresh", { exact: true })).toBeVisible();

  await expect(page.getByText("After refresh", { exact: true })).toBeVisible({ timeout: 15_000 });
  const state = await page.evaluate(() => (window as Window & { __loopRefreshState: () => { searchQueries: string[] } }).__loopRefreshState());
  expect(state.searchQueries).toEqual(["pads", "pads"]);
});

test("removing a loop folder from Settings refreshes the current query", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    const settings = {
      general: { language: "en", terminology_mode: "friendly" },
      audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 },
      library: { loop_folders: ["/audio/loops/remove-me", "/audio/loops/keep"] },
      ai: { provider: null, endpoint: null, model: null, timeout_seconds: null, jev_enabled: false, jev_endpoint: "https://api.typesafe.ai/v1/systemone", jev_model: "jev-latest" },
    };
    const removeCalls: string[] = [];
    let refreshCalls = 0;
    const queries: string[] = [];
    const result = {
      id: "loop-after-folder-removal",
      name: "Remaining loop folder result",
      path: "/audio/loops/keep/soft-pad.wav",
      folder: "/audio/loops/keep",
      tags: ["pads"],
      score: 0.94,
      semantic: true,
      analysis: { description: "A soft pad from the remaining folder" },
    };
    Object.assign(window, { __loopFolderState: () => ({ removeCalls, folders: [...settings.library.loop_folders], refreshCalls, queries }) });
    internals.invoke = async (command, args) => {
      if (command === "get_app_settings") return structuredClone(settings);
      if (command === "remove_loop_folder") {
        const folder = String(args?.folder ?? "");
        removeCalls.push(folder);
        settings.library.loop_folders = settings.library.loop_folders.filter((candidate) => candidate !== folder);
        refreshCalls += 1;
        return [{ id: "remaining-entry", name: "Soft pad", path: "/audio/loops/keep/soft-pad.wav", folder: "/audio/loops/keep", tags: ["pads"] }];
      }
      if (command === "refresh_loop_library_index") {
        refreshCalls += 1;
        return { queued: true, indexing: true };
      }
      if (command === "search_loop_library") {
        if (args?.query === "" && args?.filters === undefined) return { results: [] };
        queries.push(String(args?.query ?? ""));
        return { results: [result], semantic_available: true, index: { indexing: false } };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await ensureBrowserVisible(page);
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  const search = page.getByRole("searchbox", { name: "Search plugins, loops and project files" });
  await search.fill("pads");
  await expect(page.getByText("Remaining loop folder result", { exact: true })).toBeVisible();
  await openLoopFolderSettings(page);
  const folderRows = page.locator("#settings-library-panel .settings-row").filter({ has: page.getByRole("button", { name: "Remove folder", exact: true }) });
  await expect(folderRows).toHaveCount(2);
  await folderRows.filter({ hasText: "remove-me" }).getByRole("button").click();
  await closeSettings(page);
  await expect(page.getByText("Remaining loop folder result", { exact: true })).toBeVisible();
  await openLoopFolderSettings(page);
  await expect(folderRows).toHaveCount(1);
  await expect(folderRows).toContainText("keep");
  await closeSettings(page);

  const state = await page.evaluate(() => (window as Window & { __loopFolderState: () => { removeCalls: string[]; folders: string[]; refreshCalls: number; queries: string[] } }).__loopFolderState());
  expect(state.removeCalls).toEqual(["/audio/loops/remove-me"]);
  expect(state.folders).toEqual(["/audio/loops/keep"]);
  expect(state.refreshCalls).toBe(1);
  expect(state.queries).toEqual(["pads", "pads"]);
});

test("loop sound analysis progress unmounts and reclaims layout after vectorization finishes", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let analysisDone = false;
    Object.assign(window, { __finishLoopAnalysis: () => { analysisDone = true; } });
    const loop = { id: "loop-progress", name: "Progress loop", path: "/audio/loops/progress.wav", folder: "/audio/loops", tags: ["pads"] };
    internals.invoke = async (command, args) => {
      if (command === "list_loop_library") return [loop];
      if (command === "get_loop_library_index_status") {
        return analysisDone
          ? { indexing: false, total: 10, embedded: 9, last_error: null, retry_pending: false, vectorization: { total: 10, processed: 10, embedded: 9, failed: 1 } }
          : { indexing: true, total: 10, embedded: 3, last_error: null, retry_pending: false, vectorization: { total: 10, processed: 4, embedded: 3, failed: 1 } };
      }
      return invoke(command, args);
    };
  });

  await openLoopBrowser(page);
  const progress = page.getByRole("status").filter({ hasText: "Analyzing loop sounds: 4 / 10 (40%)" });
  await expect(progress).toBeVisible();
  const bar = progress.getByRole("progressbar", { name: "Loop sound analysis progress" });
  await expect(bar).toHaveAttribute("value", "4");
  await expect(bar).toHaveAttribute("max", "10");
  // Unreadable files stay searchable by name; they are not announced as a warning.
  await expect(page.getByText("could not be analyzed", { exact: false })).toHaveCount(0);
  const listBefore = (await page.locator(".loop-library").boundingBox())!;

  await page.evaluate(() => (window as Window & { __finishLoopAnalysis: () => void }).__finishLoopAnalysis());
  await expect(page.getByText("Analyzing loop sounds", { exact: false })).toHaveCount(0, { timeout: 5_000 });
  await expect(page.getByRole("status").filter({ hasText: "could not be analyzed" })).toHaveCount(0);
  await expect(page.locator(".loop-library-progress")).toHaveCount(0);
  const listAfter = (await page.locator(".loop-library").boundingBox())!;
  expect(listAfter.y).toBeLessThan(listBefore.y);
});
