import { expect, test } from "@playwright/test";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import type { Batch, DesktopState, TrackDetail } from "../src/types";
import { installTauriFixture } from "./tauriFixture";

const track: TrackDetail = {
  track_id: "keys", name: "Keys", kind: "audio", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [{ id: "chorus", stable_slot_id: "chorus", plugin_id: { backend: "built_in", id: "float.chorus" },
    enabled: true, params: {}, state_ref: null, latency_samples: 0 }],
  plugin_health: [], automation: [], clips: [],
};
const master: TrackDetail = { ...track, track_id: "master", kind: "master", name: "Master", effects: [] };
const empty: TrackDetail = { ...track, track_id: "empty", name: "Empty", effects: [] };

test.use({ viewport: { width: 1280, height: 1024 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

for (const theme of ["dark", "light"] as const) {
  test(`fixed Inspector identity and framed inserts (${theme})`, async ({ page }, testInfo) => {
    await page.emulateMedia({ colorScheme: theme });
    await installTauriFixture(page, { tracks: [track, empty, master] });
    await page.goto("/");
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await page.locator(".track-header-title").getByText("Keys", { exact: true }).click();
    const inspector = page.getByTestId("ci-track-panel");
    const name = inspector.getByTestId("ci-track-name");
    // タブは廃止。チャンネル一本の表示で、識別・出力・ストリップを確認する。
    await expect(inspector.getByRole("tablist")).toHaveCount(0);
    const out = process.env.FLOAT_SIDEBAR_EVIDENCE;
    const evidence = (filename: string) => out ? join(out, filename) : testInfo.outputPath(filename);
    await expect(name).toHaveValue("Keys");
    await expect(inspector.getByTestId("ci-track-output")).toContainText("Master");
    const strips = inspector.locator(".inspector-strip");
    await expect(strips).toHaveCount(2);
    for (const strip of await strips.all()) expect((await strip.boundingBox())!.width).toBe(98);
    await page.locator(".browser-pane").screenshot({ path: evidence(`${theme}-Channel.png`) });

    const frame = inspector.locator(".inspector-strip").first().locator(".effect-insert-group");
    const row = frame.locator(".plugin-insert-row");
    const add = frame.getByRole("button", { name: "+ Add Effect", exact: true });
    await expect(row).toHaveCSS("background-color", "rgb(58, 117, 157)");
    await expect(add).toBeVisible();
    const inserted = await frame.boundingBox();
    const slot = (await row.boundingBox())!;
    expect(slot.x - inserted!.x).toBe(inserted!.x + inserted!.width - slot.x - slot.width);
    expect(slot.y + slot.height).toBeLessThan(inserted!.y + inserted!.height);
    const replace = row.getByRole("button", { name: "Replace plug-in: Chorus" });
    await replace.click();
    const picker = page.getByRole("dialog", { name: "Replace plug-in" });
    await expect(picker.getByRole("button", { name: "No plug-in" })).toBeVisible();
    await expect(picker.getByRole("textbox")).toBeFocused();
    await page.screenshot({ path: evidence(`${theme}-replace.png`) });
    await picker.getByRole("textbox").press("Escape");
    await expect(picker).toHaveCount(0);
    await expect(replace).toBeFocused();
    await page.locator(".track-header-title").getByText("Empty", { exact: true }).click();
    await expect(row).toHaveCount(0);
    await expect(add).toBeVisible();
    const vacant = await frame.boundingBox();
    expect(vacant).toMatchObject({ x: inserted!.x, y: inserted!.y, width: inserted!.width });
    await page.locator(".browser-pane").screenshot({ path: evidence(`${theme}-empty.png`) });
    await writeFile(evidence(`${theme}-geometry.json`), JSON.stringify({ inserted, slot, vacant }, null, 2));
  });
}

test("centres the empty Inspector in its panel", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track, empty, master] });
  await page.goto("/");
  const panel = page.getByTestId("ci-no-selection");
  await expect(panel).toBeVisible();
  const centres = await panel.evaluate(el => {
    const mid = (r: DOMRect) => r.left + r.width / 2;
    return { parent: mid(el.parentElement!.getBoundingClientRect()), kids: [...el.children].map(k => mid(k.getBoundingClientRect())) };
  });
  expect(centres.kids.length).toBeGreaterThan(0);
  for (const kid of centres.kids) expect(Math.abs(kid - centres.parent)).toBeLessThan(1);
});

test("both Inspector name fields share one draft, cancel together, and commit to the selected track", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track, empty, master] });
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__!;
    const invoke = ipc.invoke;
    const renames: Array<{ track: string; name: string }> = [];
    ipc.invoke = async (command, args = {}) => {
      if (command === "test_sidebar_renames") return renames;
      if (command === "apply_batch") {
        for (const edit of (args.batch as Batch).commands) {
          if (edit.kind === "rename_track") renames.push(edit.payload);
        }
      }
      if (command === "query_state") {
        const state = await invoke(command, args) as DesktopState;
        return { ...state, revision: state.revision + renames.length, tracks: state.tracks.map(current => ({
          ...current, name: renames.findLast(entry => entry.track === current.track_id)?.name ?? current.name,
        })) };
      }
      return invoke(command, args);
    };
  });
  await page.goto("/");
  await page.locator(".track-header-title").getByText("Keys", { exact: true }).click();
  const header = page.getByTestId("ci-track-name");
  const strip = page.getByTestId("ci-strip-track-name");
  await header.fill("Canceled");
  await expect(strip).toHaveValue("Canceled");
  await header.press("Escape");
  await expect(strip).toHaveValue("Keys");
  await strip.fill("Electric Keys");
  await expect(header).toHaveValue("Electric Keys");
  await strip.press("Enter");
  const timeline = page.locator('.track-header[data-track-id="keys"] .track-header-title strong');
  await expect(timeline).toHaveText("Electric Keys");
  await header.fill("Room Keys");
  await header.press("Enter");
  await expect(timeline).toHaveText("Room Keys");
  await expect(header).toHaveValue("Room Keys");
  await expect(strip).toHaveValue("Room Keys");
  expect(await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_sidebar_renames"))).toEqual([
    { track: "keys", name: "Electric Keys" }, { track: "keys", name: "Room Keys" },
  ]);
});