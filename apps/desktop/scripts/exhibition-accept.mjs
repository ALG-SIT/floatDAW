// Opt-in live acceptance: requires an already running exhibition server and a logged-in Codex.
import { chromium } from "@playwright/test";
import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { resolve } from "node:path";

const base = process.argv[2] ?? "http://127.0.0.1:1436";
const out = resolve(process.argv[3] ?? "../../tmp/exhibition-accept");
const cycles = Number(process.argv[4] ?? "2");
assert.ok(Number.isInteger(cycles) && cycles >= 1 && cycles <= 2);
await mkdir(out, { recursive: true });
const browser = await chromium.launch({ headless: true, args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] });
const page = await browser.newPage({ viewport: { width: 1920, height: 1080 } });
const errors = [];
page.on("pageerror", error => errors.push(error.message));
page.on("console", message => { if (message.type() === "error" && /Maximum update depth|Uncaught|Error boundary/i.test(message.text())) errors.push(message.text()); });
const reports = [];
try {
  await page.goto(`${base}/exhibition`);
  if (process.argv[5] === "en") await page.locator("#language").selectOption("en");
  await page.waitForFunction(() => !document.querySelector("#begin").disabled);
  assert.equal(await page.locator("aside").count(), 0);
  assert.equal(await page.locator("#daw").getAttribute("src"), null);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.screenshot({ path: `${out}/idle-light.png` });
  await page.evaluate(() => { localStorage.setItem("float-theme-preference", "dark"); window.dispatchEvent(new StorageEvent("storage", { key: "float-theme-preference", newValue: "dark" })); });
  await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
  await page.screenshot({ path: `${out}/idle-dark.png` });
  let previousId;
  for (let cycle = 1; cycle <= cycles; cycle++) {
    if (cycle > 1) await page.locator("#home").click();
    await page.locator("#begin").click();
    await page.locator("#choose-default").click();
    const started = Date.now();
    let previousStatus = "";
    let layoutChecked = false;
    while (true) {
      const state = await page.evaluate(async () => (await fetch('/exhibition/status')).json());
      const label = `${state.status}:${state.step ?? 0}:${state.tracks}`;
      if (label !== previousStatus) { console.log(`cycle ${cycle} ${Math.round((Date.now() - started) / 1000)}s ${label}`); previousStatus = label; }
      if (state.runtimeId && !layoutChecked) {
        const frame = page.frameLocator("#daw");
        await frame.locator(".app-shell").waitFor({ state: "visible", timeout: 60_000 });
        assert.equal(await frame.locator(".browser-pane").isVisible(), true);
        assert.equal(await frame.locator(".ai-pane").isVisible(), true);
        assert.equal(await frame.locator(".bottom-dock").isVisible(), true);
        assert.equal(await frame.locator("#bottom-editor-content").isVisible(), true);
        assert.equal(await frame.locator('[name="partner-backend"]').inputValue(), "codex");
        layoutChecked = true;
        assert.notEqual(state.runtimeId, previousId);
        previousId = state.runtimeId;
        await page.screenshot({ path: `${out}/cycle-${cycle}-partner.png` });
      }
      if (["complete", "error", "cancelled"].includes(state.status)) {
        reports.push({ ...state, durationSeconds: (Date.now() - started) / 1000, layoutChecked });
        await page.screenshot({ path: `${out}/cycle-${cycle}-${state.status}.png` });
        assert.equal(state.status, "complete", state.description);
        assert.equal(state.audioObserved, true);
        assert.ok(state.externalTracks.length > 0);
        assert.ok(state.capture.rms > 0);
        assert.equal(state.capture.dropped, 0);
        break;
      }
      if (Date.now() - started > 370_000) throw new Error("Live acceptance exceeded its deadline");
      await page.waitForTimeout(1000);
    }
  }
  assert.deepEqual(errors, []);
} finally {
  await writeFile(`${out}/report.json`, JSON.stringify({ reports, errors }, null, 2));
  await browser.close();
}
