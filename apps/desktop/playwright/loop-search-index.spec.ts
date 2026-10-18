import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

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
  await page.getByRole("button", { name: "Browser", exact: true }).click();
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("ambient texture");
  await page.getByRole("button", { name: "Semantic search", exact: true }).click();

  await expect(page.getByText("Existing ambient bed", { exact: true })).toBeVisible();
  await expect.poll(() => page.evaluate(() => (window as Window & { __loopSearchCalls: number }).__loopSearchCalls)).toBeGreaterThan(1);
  await expect(page.getByText("Newly indexed glass pad", { exact: true })).toBeVisible();
  await expect(page.getByText("Shimmering glass pad with a long tail", { exact: true })).toBeVisible();
});

test("semantic Browser search retries after the shared embedding worker reports busy", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let searchCalls = 0;
    Object.assign(window, { __busyLoopSearchCalls: () => searchCalls });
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
      if (command === "search_loop_library") {
        searchCalls += 1;
        return searchCalls === 1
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
  await page.getByRole("button", { name: "Browser", exact: true }).click();
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("ambient");
  await page.getByRole("button", { name: "Semantic search", exact: true }).click();

  await expect(page.getByText("Search result after worker freed", { exact: true })).toBeVisible({ timeout: 8000 });
  await expect.poll(() => page.evaluate(() => (window as Window & { __busyLoopSearchCalls: () => number }).__busyLoopSearchCalls())).toBeGreaterThanOrEqual(2);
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
  await page.getByRole("button", { name: "Browser", exact: true }).click();
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  const search = page.getByRole("searchbox", { name: "Search plugins, loops and project files" });
  const semanticToggle = page.getByRole("button", { name: "Semantic search", exact: true });
  await search.fill("older query");
  await semanticToggle.click();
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
  await page.getByRole("button", { name: "Browser", exact: true }).click();
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("pads");
  await page.getByRole("button", { name: "Semantic search", exact: true }).click();

  await expect(page.getByText("Loop index capacity reached. Open Folders, remove folders from the index, then choose Refresh loops. Audio files are not deleted.", { exact: true })).toBeVisible();
  await expect(page.getByText(/internal detail|private\/plugin-scan/)).toHaveCount(0);
});

test("Refresh loops forces an index refresh and repeats the current Browser query", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let refreshCalls = 0;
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
    Object.assign(window, { __loopRefreshState: () => ({ refreshCalls, searchQueries: [...searchQueries] }) });
    internals.invoke = async (command, args) => {
      if (command === "refresh_loop_library_index") {
        refreshCalls += 1;
        return { queued: true, indexing: true };
      }
      if (command === "list_loop_library") return [];
      if (command === "search_loop_library") {
        searchQueries.push(String(args?.query ?? ""));
        return {
          results: [searchQueries.length === 1 ? initialResult : refreshedResult],
          semantic_available: true,
          index: { indexing: false },
        };
      }
      return invoke(command, args);
    };
  });

  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProject).toBeVisible();
  await emptyProject.click();
  await page.getByRole("button", { name: "Browser", exact: true }).click();
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  const search = page.getByRole("searchbox", { name: "Search plugins, loops and project files" });
  await search.fill("pads");
  await page.getByRole("button", { name: "Semantic search", exact: true }).click();
  await expect(page.getByText("Before refresh", { exact: true })).toBeVisible();

  await page.getByRole("button", { name: "Refresh loops", exact: true }).click();
  await expect(page.getByText("After refresh", { exact: true })).toBeVisible();
  const state = await page.evaluate(() => (window as Window & { __loopRefreshState: () => { refreshCalls: number; searchQueries: string[] } }).__loopRefreshState());
  expect(state.refreshCalls).toBe(1);
  expect(state.searchQueries).toEqual(["pads", "pads"]);
});

test("removing a loop folder updates settings and force-refreshes the current query", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    const settings = {
      general: { language: "en", terminology_mode: "friendly" },
      audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 },
      library: { loop_folders: ["/audio/loops/remove-me", "/audio/loops/keep"] },
      ai: { provider: null, endpoint: null, model: null, timeout_seconds: null, cloud_consent: false, jev_enabled: false, jev_endpoint: "https://api.typesafe.ai/v1/systemone", jev_model: "jev-latest", jev_cloud_consent: false },
    };
    const setCalls: Array<{ settings: typeof settings; applyAudio: boolean }> = [];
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
    Object.assign(window, { __loopFolderState: () => ({ setCalls, refreshCalls, queries }) });
    internals.invoke = async (command, args) => {
      if (command === "get_app_settings") return structuredClone(settings);
      if (command === "set_app_settings") {
        const next = args?.settings as typeof settings;
        setCalls.push({ settings: structuredClone(next), applyAudio: Boolean(args?.applyAudio) });
        settings.library = structuredClone(next.library);
        return null;
      }
      if (command === "list_loop_library") return [];
      if (command === "refresh_loop_library_index") {
        refreshCalls += 1;
        return { queued: true, indexing: true };
      }
      if (command === "search_loop_library") {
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
  await page.getByRole("button", { name: "Browser", exact: true }).click();
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  const search = page.getByRole("searchbox", { name: "Search plugins, loops and project files" });
  await search.fill("pads");
  await page.getByRole("button", { name: "Semantic search", exact: true }).click();
  await expect(page.getByText("Remaining loop folder result", { exact: true })).toBeVisible();
  await page.getByText("Folders", { exact: true }).click();
  const assertFolderControlsFitPane = async () => {
    const pane = await page.locator(".browser-pane").boundingBox();
    expect(pane).not.toBeNull();
    const buttons = page.locator(".loop-library-folder-controls button");
    await expect(buttons).toHaveCount(3);
    for (let index = 0; index < await buttons.count(); index += 1) {
      const box = await buttons.nth(index).boundingBox();
      expect(box).not.toBeNull();
      expect(box!.x).toBeGreaterThanOrEqual(pane!.x - 1);
      expect(box!.x + box!.width).toBeLessThanOrEqual(pane!.x + pane!.width + 1);
    }
  };
  await assertFolderControlsFitPane();
  await page.setViewportSize({ width: 1180, height: 720 });
  await assertFolderControlsFitPane();
  await page.setViewportSize({ width: 1280, height: 720 });
  await page.getByRole("button", { name: "Remove folder /audio/loops/remove-me", exact: true }).click();
  await expect(page.getByText("Remaining loop folder result", { exact: true })).toBeVisible();

  const state = await page.evaluate(() => (window as Window & { __loopFolderState: () => { setCalls: Array<{ settings: { library: { loop_folders: string[] } }; applyAudio: boolean }>; refreshCalls: number; queries: string[] } }).__loopFolderState());
  expect(state.setCalls).toHaveLength(1);
  expect(state.setCalls[0].settings.library.loop_folders).toEqual(["/audio/loops/keep"]);
  expect(state.setCalls[0].applyAudio).toBe(false);
  expect(state.refreshCalls).toBe(1);
  expect(state.queries).toEqual(["pads", "pads"]);
});
