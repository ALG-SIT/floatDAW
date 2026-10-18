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
  if (await emptyProject.count()) await emptyProject.click();
  await page.getByRole("button", { name: "Browser", exact: true }).click();
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await page.getByRole("searchbox", { name: "Search plugins, loops and project files" }).fill("ambient texture");
  await page.getByRole("button", { name: "Semantic search", exact: true }).click();

  await expect(page.getByText("Existing ambient bed", { exact: true })).toBeVisible();
  await expect.poll(() => page.evaluate(() => (window as Window & { __loopSearchCalls: number }).__loopSearchCalls)).toBeGreaterThan(1);
  await expect(page.getByText("Newly indexed glass pad", { exact: true })).toBeVisible();
  await expect(page.getByText("Shimmering glass pad with a long tail", { exact: true })).toBeVisible();
});
