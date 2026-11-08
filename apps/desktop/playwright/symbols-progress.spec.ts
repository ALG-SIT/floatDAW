import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";
import type { TrackDetail } from "../src/types";

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const track: TrackDetail = {
  track_id: "Piano", kind: "midi", name: "Piano", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [{
    clip_id: "clip-Piano", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 15360000 },
    content: { type: "midi", value: { notes: [], events: [], local_start: 0, local_len: 15360000 } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
  }],
};

test("symbols retain names and toggle semantics across transport and piano tools", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  await page.locator(".transport-options:not(.tempo-map-popover) summary").click();
  const metronome = page.getByRole("button", { name: "Toggle Metronome", exact: true });
  await expect(metronome.locator('[data-icon="metronome"]')).toBeVisible();
  await expect(metronome).toHaveAttribute("aria-pressed", "false");
  await runNativeMenuCommand(page, "view.settings");
  await expect(page.getByRole("dialog", { name: "Settings", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  // The toolbar now spans the window, so this popover is anchored above the
  // track headers. Reopen it, then dismiss it like a user before using them.
  const options = page.locator(".transport-options:not(.tempo-map-popover)");
  await options.locator("summary").click();
  await expect(options).toHaveAttribute("open", "");
  await page.keyboard.press("Escape");
  await expect(options).not.toHaveAttribute("open", "");
  await page.locator(".track-header-title").getByText("Piano", { exact: true }).click();
  const hitbox = (await page.locator('[data-clip-id="clip-Piano"]').first().boundingBox())!;
  await page.mouse.click(hitbox.x + 30, hitbox.y + 14);
  await page.getByRole("tab", { name: "Piano Roll", exact: true }).click();
  const toolbar = page.locator('.piano-roll-toolbar');
  const actions = page.locator(".piano-note-actions summary");
  await actions.click();
  await expect(toolbar.getByRole("button", { name: "Humanize", exact: true })).toHaveText("Humanize");
  await actions.press("Escape");
  await expect(actions).toBeFocused();
  const snap = toolbar.getByRole("button", { name: "Snap", exact: true });
  await expect(snap.locator('[data-icon="snap"]')).toBeVisible();
  const pressed = await snap.getAttribute("aria-pressed");
  await snap.click();
  await expect(snap).toHaveAttribute("aria-pressed", pressed === "true" ? "false" : "true");
  await expect(toolbar.getByRole("button", { name: "Zoom H: Zoom in", exact: true })).toBeVisible();
  await expect.poll(async () => toolbar.locator("button").evaluateAll(nodes => {
    const rects = nodes.filter(node => node.getClientRects().length).map(node => node.getBoundingClientRect());
    return rects.every((a, index) => rects.slice(index + 1).every(b =>
      a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top));
  })).toBe(true);
  await page.screenshot({ path: "../../artifacts/ux-symbols/piano-tools.png" });
  expect(await page.locator('main').innerText()).not.toMatch(/[\p{Emoji_Presentation}\uFE0F]/u);
});

test("footer ring keeps its footprint as progress becomes known and respects reduced motion", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    const transform = internals.transformCallback;
    const callbacks = new Map<number, (message: unknown) => void>();
    let listener: number | undefined;
    let jobId: unknown;
    internals.transformCallback = (callback, once) => { const id = transform(callback, once); callbacks.set(id, callback); return id; };
    internals.invoke = async (command, args) => {
      if (command === "pick_import_files") return ["/tmp/Session recording.wav"];
      if (command === "plugin:event|listen" && args?.event === "float://import-progress") listener = Number(args.handler);
      if (command === "import_media_new_track") { jobId = args?.jobId; return null; }
      return invoke(command, args);
    };
    window.addEventListener("test-import-progress", () => {
      if (listener !== undefined) callbacks.get(listener)?.({ event: "float://import-progress", id: 1,
        payload: { job_id: jobId, file_name: "Session recording.wav", stage: "decode", progress: .5, error: null } });
    });
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await page.getByTestId("empty-timeline-import").click();
  const progress = page.locator('.session-activity [role="progressbar"]');
  await expect(progress).toBeVisible();
  await expect(progress).not.toHaveAttribute("aria-valuenow");
  const before = await progress.boundingBox();
  const cancelBefore = await page.locator('.import-cancel-button').boundingBox();
  await page.emulateMedia({ reducedMotion: "reduce" });
  expect(await progress.locator('svg').evaluate(node => getComputedStyle(node).animationName)).toBe("none");
  await page.evaluate(() => window.dispatchEvent(new Event("test-import-progress")));
  await expect(progress).toHaveAttribute("aria-valuenow", "50");
  expect(await progress.boundingBox()).toEqual(before);
  expect(await page.locator('.import-cancel-button').boundingBox()).toEqual(cancelBefore);
  await page.screenshot({ path: "../../artifacts/ux-symbols/import-ring.png" });
});
