import { expect, test } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import type { MidiNote, TrackDetail } from "../src/types";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";

const note: MidiNote = { start: 0, len: 240_000, key: 60, velocity: 88 };
const midiTrack: TrackDetail = {
  track_id: "polish-piano", kind: "midi", name: "Piano", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [{
    clip_id: "polish-notes", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 3_840_000 },
    content: { type: "midi", value: { notes: [note], events: [], local_start: 0, local_len: 3_840_000 } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
  }],
};

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

for (const width of [1280, 1920]) {
  for (const colorScheme of ["light", "dark"] as const) {
    test(`workspace islands and tab insets remain aligned at ${width}px in ${colorScheme} mode`, async ({ page }) => {
      await installTauriFixture(page, { tracks: [midiTrack] });
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme });
      await page.goto("/");
      const emptyProject = page.getByRole("button", { name: /^Empty project/ });
      if (await emptyProject.count()) await emptyProject.click();
      if (!(await page.locator(".browser-pane").isVisible())) await page.getByRole("button", { name: "Browser", exact: true }).click();
      await expect(page.locator(".browser-pane")).toBeVisible();

      const left = page.locator(".browser-pane");
      const right = page.locator(".ai-pane");
      await expect(left).toBeVisible();
      await expect(page.locator(".browser-search-row")).toBeVisible();
      const leftHeaderBox = await page.locator(".browser-tabs").boundingBox();
      expect(leftHeaderBox).not.toBeNull();
      for (const island of [left, page.locator(".timeline-viewport")]) {
        const radius = await island.evaluate(node => getComputedStyle(node).borderTopLeftRadius);
        expect(parseFloat(radius)).toBe(12);
      }

      const assertTabInset = async (island: ReturnType<typeof page.locator>, tab: ReturnType<typeof page.locator>) => {
        const [islandBox, tabBox] = await Promise.all([island.boundingBox(), tab.boundingBox()]);
        expect(islandBox).not.toBeNull();
        expect(tabBox).not.toBeNull();
        expect(tabBox!.x - islandBox!.x).toBeGreaterThanOrEqual(4);
        expect(tabBox!.y - islandBox!.y).toBeGreaterThanOrEqual(4);
        expect(islandBox!.x + islandBox!.width - (tabBox!.x + tabBox!.width)).toBeGreaterThanOrEqual(4);
        expect(await tab.evaluate(node => getComputedStyle(node).borderTopLeftRadius)).toBe("8px");
        const tabStyle = await tab.evaluate(node => {
          const style = getComputedStyle(node);
          return { bottomBorder: style.borderBottomWidth, background: style.backgroundColor };
        });
        expect(tabStyle.bottomBorder).toBe("0px");
        expect(tabStyle.background).not.toBe("rgba(0, 0, 0, 0)");
      };
      await assertTabInset(left, left.locator(".panel-tabs [role=tab][aria-selected=true]"));

      // At compact widths the layout intentionally shows one sidebar at a time.
      if (!(await right.isVisible())) await page.locator(".context-toggle").click();
      if (!(await right.isVisible())) await page.locator(".library-toggle").click();
      if (!(await right.isVisible())) await page.locator(".context-toggle").click();
      await expect(right).toBeVisible();
      const rightHeaderBox = await page.locator(".context-tabs").boundingBox();
      expect(rightHeaderBox).not.toBeNull();
      expect(Math.abs(leftHeaderBox!.y - rightHeaderBox!.y)).toBeLessThanOrEqual(1);
      expect(Math.abs(leftHeaderBox!.height - rightHeaderBox!.height)).toBeLessThanOrEqual(1);
      expect(parseFloat(await right.evaluate(node => getComputedStyle(node).borderTopLeftRadius))).toBe(12);
      await assertTabInset(right, right.locator(".panel-tabs [role=tab][aria-selected=true]"));

      for (const oldLabel of ["Save", "Save as Template…", "Settings", "Export audio"]) {
        await expect(page.locator(".workspace-toolbar").getByRole("button", { name: oldLabel, exact: true })).toHaveCount(0);
      }
      const screenshotPath = resolve(process.cwd(), "../..", "tmp", "workspace-polish", `${width}-${colorScheme}.png`);
      mkdirSync(dirname(screenshotPath), { recursive: true });
      await page.screenshot({ path: screenshotPath });
    });
  }
}

test("topbar sidebar toggles stay available and ACP backend choice persists locally", async ({ page }) => {
  await installTauriFixture(page, { tracks: [midiTrack] });
  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  if (await emptyProject.count()) await emptyProject.click();
  await expect(page.locator(".library-toggle, .dock-toggle, .context-toggle")).toHaveCount(3);
  await expect(page.locator(".pane-close-btn, .context-close")).toHaveCount(0);
  await page.locator(".library-toggle").click();
  await expect(page.locator(".library-toggle")).toBeFocused();
  await page.locator(".library-toggle").click();
  await expect(page.locator(".browser-pane")).toBeVisible();

  await page.locator(".context-toggle").click();
  await expect(page.locator(".ai-pane")).toBeVisible();
  await page.locator(".context-toggle").click();
  await expect(page.locator(".context-toggle")).toBeFocused();

  await runNativeMenuCommand(page, "view.settings");
  const settings = page.getByRole("dialog", { name: "Settings", exact: true });
  await expect(settings).toBeVisible();
  await settings.getByRole("tab", { name: "ACP", exact: true }).click();
  const backend = settings.locator("#settings-acp-backend");
  await backend.selectOption("claude");
  await expect.poll(() => page.evaluate(() => localStorage.getItem("floatdaw.partnerBackend"))).toBe("claude");
  await page.reload();
  await runNativeMenuCommand(page, "view.settings");
  const reloadedSettings = page.getByRole("dialog", { name: "Settings", exact: true });
  await reloadedSettings.getByRole("tab", { name: "ACP", exact: true }).click();
  await expect(reloadedSettings.locator("#settings-acp-backend")).toHaveValue("claude");
});

test("MIDI note details and mute action remain available in the workspace", async ({ page }) => {
  await installTauriFixture(page, { tracks: [midiTrack] });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__! as unknown as {
      invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>;
    };
    const original = internals.invoke.bind(internals);
    internals.invoke = async (command, args = {}) => {
      if (command === "apply_batch") (window as Window & { __capturedBatches?: unknown[] }).__capturedBatches?.push(args.batch);
      return original(command, args);
    };
    (window as Window & { __capturedBatches?: unknown[] }).__capturedBatches = [];
  });
  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  if (await emptyProject.count()) await emptyProject.click();
  const clip = await page.locator('[data-clip-id="polish-notes"]').boundingBox();
  expect(clip).not.toBeNull();
  await page.mouse.click(clip!.x + 30, clip!.y + 12);
  await page.getByRole("tab", { name: "Piano Roll", exact: true }).click();
  await expect(page.locator(".grid-note")).toHaveCount(1);
  await expect(page.locator(".grid-note").first()).toContainText("C4");

  await page.locator(".bottom-dock").getByRole("tab", { name: "Mixer", exact: true }).click();
  await page.locator(".channel-strip").filter({ has: page.getByRole("button", { name: "Piano", exact: true }) })
    .getByRole("button", { name: "Piano, Mute", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as Window & { __capturedBatches?: Array<{ commands?: Array<{ kind: string; payload: Record<string, unknown> }> }> }).__capturedBatches ?? []))
    .toEqual(expect.arrayContaining([expect.objectContaining({ commands: expect.arrayContaining([
      expect.objectContaining({ kind: "set_track_param", payload: expect.objectContaining({ value: expect.objectContaining({ type: "mute", value: true }) }) }),
    ]) })]));
});

test("loop analysis progress is visible while the library is indexing", async ({ page }) => {
  await installTauriFixture(page, { tracks: [midiTrack] });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__! as unknown as {
      invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>;
    };
    const original = internals.invoke.bind(internals);
    internals.invoke = async (command, args = {}) => command === "get_loop_library_index_status"
      ? { indexing: true, total: 8, embedded: 2, last_error: null, retry_pending: false, vectorization: { total: 8, processed: 3, embedded: 2, failed: 0 } }
      : original(command, args);
  });
  await page.goto("/");
  const emptyProject = page.getByRole("button", { name: /^Empty project/ });
  if (await emptyProject.count()) await emptyProject.click();
  await page.getByRole("tab", { name: "Loops", exact: true }).click();
  await expect(page.getByRole("progressbar")).toHaveAttribute("value", "3");
  await expect(page.getByText(/3\s*\/\s*8/)).toBeVisible();
});

test("startup home keeps the installed application icon visible", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__! as unknown as {
      invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>;
    };
    const original = internals.invoke.bind(internals);
    internals.invoke = async (command, args = {}) => command === "get_startup_state"
      ? { phase: "hub", error: null }
      : original(command, args);
  });
  await page.goto("/");
  const icon = page.locator(".startup-hub-brand .app-icon");
  await expect(icon).toBeVisible();
  await expect.poll(() => icon.evaluate(node => (node as HTMLImageElement).naturalWidth)).toBeGreaterThan(0);
});

