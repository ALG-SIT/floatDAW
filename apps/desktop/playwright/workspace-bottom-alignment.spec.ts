import process from "node:process";
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

for (const open of [false, true]) {
  test(`workspace panels align with the lower dock ${open ? "visible" : "hidden"}`, async ({ page }) => {
    const fixture = process.env.FLOAT_S1_JAZZ_STATE;
    await installTauriFixture(page, fixture ? JSON.parse(readFileSync(fixture, "utf8")) : { tracks: [{
      track_id: "midi", name: "MIDI", kind: "midi", gain_db: 0, pan: 0, mute: false, solo: false,
      effects: [], plugin_health: [], automation: [], clips: [],
    }] });
    await page.goto("/");
    for (const selector of [".library-toggle", ".context-toggle", ".dock-toggle"]) {
      const toggle = page.locator(selector);
      if (await toggle.getAttribute("aria-expanded") !== String(selector === ".dock-toggle" ? open : true)) await toggle.click();
    }
    const editor = page.locator(open ? ".editor-pane .bottom-dock" : ".editor-pane .timeline-viewport");
    const panels = [page.locator("aside.browser-pane"), editor, page.locator("aside.ai-pane")];
    for (const panel of panels) await expect(panel).toBeVisible();
    const bottoms = async () => Promise.all(panels.map(async panel => {
      const box = await panel.boundingBox();
      return box ? box.y + box.height : null;
    }));
    const status = (await page.locator(".status-bar").boundingBox())!;
    const expected = Array(3).fill(status.y - 8);
    const dir = process.env.FLOAT_UI_EVIDENCE_DIR;
    // The before image deliberately captures the old misalignment.
    if (process.env.FLOAT_S1_CAPTURE_PHASE !== "before") await expect.poll(bottoms).toEqual(expected);
    if (fixture && dir) {
      console.log(`${open ? "visible" : "hidden"} bottoms (left, center, right):`, await bottoms());
      await page.screenshot({ path: `${dir}/dock-${process.env.FLOAT_S1_CAPTURE_PHASE ?? "after"}-${open ? "visible" : "hidden"}.png` });
    }
    if (process.env.FLOAT_S1_CAPTURE_PHASE === "before") await expect.poll(bottoms).toEqual(expected);
  });
}
