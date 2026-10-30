import { readFile } from "node:fs/promises";
import { expect, test } from "@playwright/test";
test.use({ viewport: { width: 1440, height: 900 } });
for (const mode of ["default", "request"] as const) {
  test(`${mode}: full screen introduction, choice, then studio`, async ({ page }, info) => {
    const html = await readFile(new URL("../scripts/exhibition.html", import.meta.url), "utf8");
    const requests: unknown[] = [];
    let started = false;
    await page.route("**/exhibition", route => route.fulfill({ contentType: "text/html; charset=utf-8", body: html }));
    await page.route("**/exhibition/status", route => route.fulfill({ json: { status: started ? "starting" : "idle", busy: started, cycle: started ? 1 : 0, tracks: 0, title: "新しい曲を準備しています", description: "空のプロジェクトを開きます。" } }));
    await page.route("**/exhibition/start", route => { requests.push(route.request().postDataJSON()); started = true; return route.fulfill({ status: 202, json: { ticket: "test-owner", cycle: 1 } }); });
    await page.goto("/exhibition");
    await expect(page.locator("#welcome")).toBeVisible();
    await expect(page.locator("#daw")).not.toHaveAttribute("src");
    await expect(page.locator("#home")).toBeHidden();
    await page.screenshot({ path: info.outputPath("welcome.png") });
    await page.locator("#begin").click();
    await expect(page.locator("#choice")).toBeVisible();
    expect(requests).toHaveLength(0);
    await page.screenshot({ path: info.outputPath("choice.png") });
    if (mode === "request") {
      await page.locator("#choose-request").click();
      await expect(page.locator("#request")).toBeVisible();
      await expect(page.locator("#submit-request")).toBeDisabled();
      await page.locator("[data-prompt]").first().click();
      await expect(page.locator("#visitor-prompt")).toHaveValue(/星空/);
      await page.locator("#visitor-prompt").fill("雨の街を歩く、落ち着いたジャズ");
      expect(requests).toHaveLength(0);
      await page.screenshot({ path: info.outputPath("request.png") });
      await page.locator("#submit-request").click();
    } else await page.locator("#choose-default").click();
    await expect(page.locator("#studio")).toBeVisible();
    expect(requests).toEqual([{ language: "ja", prompt: mode === "default" ? "" : "雨の街を歩く、落ち着いたジャズ" }]);
    await expect(page.locator("#home")).toBeHidden();
    await expect(page.locator("#stop")).toBeVisible();
  });
}

test("small screens support back navigation without starting a generation", async ({ page }, info) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.emulateMedia({ reducedMotion: "reduce" });
  const html = await readFile(new URL("../scripts/exhibition.html", import.meta.url), "utf8");
  let starts = 0;
  await page.route("**/exhibition", route => route.fulfill({ contentType: "text/html; charset=utf-8", body: html }));
  await page.route("**/exhibition/status", route => route.fulfill({ json: { status: "idle", busy: false, cycle: 0, tracks: 0, title: "待機", description: "待機" } }));
  await page.route("**/exhibition/start", route => { starts++; return route.fulfill({ status: 500 }); });
  await page.goto("/exhibition");
  await page.locator("#begin").click();
  await page.locator("#choose-request").click();
  await page.locator("#visitor-prompt").fill("静かな曲");
  await page.screenshot({ path: info.outputPath("request-mobile.png") });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.locator('#request [data-go="choice"]').click();
  await expect(page.locator("#choice")).toBeVisible();
  await page.locator('#choice [data-go="welcome"]').click();
  await expect(page.locator("#welcome-title")).toBeFocused();
  expect(starts).toBe(0);
  await expect(page.locator("#daw")).not.toHaveAttribute("src");
});

test("a completed song stays behind the welcome screen and opens as an observer", async ({ page }) => {
  const html = await readFile(new URL("../scripts/exhibition.html", import.meta.url), "utf8");
  await page.route("**/exhibition", route => route.fulfill({ contentType: "text/html; charset=utf-8", body: html }));
  await page.route("**/exhibition/status", route => route.fulfill({ json: { status: "complete", busy: false, cycle: 2, tracks: 4, runtimeId: "existing", canReplay: true, title: "完成しました", description: "再生できます。" } }));
  await page.route("**/?exhibitionDaw=1&exhibitionReadOnly=1*", route => route.fulfill({ contentType: "text/html", body: "<p>Read-only DAW fixture</p>" }));
  await page.goto("/exhibition");
  await expect(page.locator("#view-existing")).toBeVisible();
  await expect(page.locator("#daw")).not.toHaveAttribute("src");
  await page.locator("#view-existing").click();
  await expect(page.locator("#daw")).toHaveAttribute("src", /exhibitionReadOnly=1/);
  await expect(page.locator("#replay")).toBeVisible();
  await page.route("**/exhibition/home", route => route.fulfill({ status: 204 }));
  await page.locator("#home").click();
  await expect(page.locator("#welcome")).toBeVisible();
  await expect(page.locator("#daw")).not.toHaveAttribute("src");
  await expect(page.locator("#studio")).toBeHidden();
});

test("opens the credited showcase and returns to the full screen home", async ({ page }) => {
  const html = await readFile(new URL("../scripts/exhibition.html", import.meta.url), "utf8");
  let opened = false;
  const requests: string[] = [];
  await page.route("**/exhibition", route => route.fulfill({ contentType: "text/html; charset=utf-8", body: html }));
  await page.route("**/exhibition/status", route => route.fulfill({ json: { status: opened ? "complete" : "idle", busy: false, cycle: 1, tracks: opened ? 11 : 0, runtimeId: opened ? "showcase-copy" : null, mode: opened ? "showcase" : null, demoAvailable: true, title: "ClaudeVoc", description: "Claude Opus 5.5" } }));
  await page.route("**/exhibition/open-demo", route => { requests.push("open-demo"); opened = true; return route.fulfill({ status: 202 }); });
  await page.route("**/exhibition/home", route => { requests.push("home"); opened = false; return route.fulfill({ status: 204 }); });
  await page.route("**/?exhibitionDaw=1&exhibitionReadOnly=1&exhibitionShowcase=1*", route => route.fulfill({ contentType: "text/html", body: "<p>Showcase fixture</p>" }));
  await page.goto("/exhibition");
  await expect(page.locator("#open-demo")).toHaveText("完成済みデモを開く →");
  await page.locator("#open-demo").click();
  await expect(page.locator("#daw")).toHaveAttribute("src", /exhibitionShowcase=1/);
  expect(await page.locator("#daw").evaluate(node => getComputedStyle(node).pointerEvents)).toBe("auto");
  await expect(page.locator(".steps")).toBeHidden();
  await expect(page.locator("#home")).toHaveText("ホームへ戻る");
  await page.locator("#home").click();
  await expect(page.locator("#welcome")).toBeVisible();
  await expect(page.locator("#daw")).not.toHaveAttribute("src");
  expect(requests).toEqual(["open-demo", "home"]);
});

test("English selection covers the flow and hides the source project title", async ({ page }) => {
  const html = await readFile(new URL("../scripts/exhibition.html", import.meta.url), "utf8");
  let opened = false;
  let payload: unknown;
  await page.route("**/exhibition", route => route.fulfill({ contentType: "text/html; charset=utf-8", body: html }));
  await page.route("**/exhibition/status", route => route.fulfill({ json: { status: opened ? "complete" : "idle", busy: false, cycle: 1, tracks: 11, runtimeId: opened ? "copy" : null, mode: opened ? "showcase" : null, demoAvailable: true, title: "SECRET PROJECT TITLE", description: "original.floatproj" } }));
  await page.route("**/exhibition/open-demo", route => { opened = true; return route.fulfill({ status: 202 }); });
  await page.route("**/exhibition/home", route => { opened = false; return route.fulfill({ status: 204 }); });
  await page.route("**/exhibition/start", route => { payload = route.request().postDataJSON(); return route.fulfill({ status: 202, json: { ticket: "en-ticket", cycle: 2 } }); });
  await page.route("**/?exhibitionDaw=1*", route => route.fulfill({ contentType: "text/html", body: "<p>Workspace fixture</p>" }));
  await page.goto("/exhibition");
  await page.locator("#language").selectOption("en");
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await expect(page.locator("#begin")).toHaveText("Start composing ↗");
  await expect(page.locator(".demo-library small")).toHaveText("Created by Claude Opus 5.5");
  await page.locator("#open-demo").click();
  await expect(page.locator("#studio-title")).toHaveText("A finished piece, created with AI");
  await expect(page.locator("#studio")).not.toContainText("SECRET PROJECT TITLE");
  await expect(page.locator("#studio")).not.toContainText("original.floatproj");
  await expect(page.locator("#daw")).toHaveAttribute("src", /exhibitionLang=en/);
  await page.locator("#home").click();
  await page.locator("#begin").click();
  await page.locator("#choose-request").click();
  await expect(page.locator("#request-title")).toHaveText("What does your idea sound like?");
  await page.locator("#visitor-prompt").fill("Gentle jazz");
  await page.locator("#submit-request").click();
  expect(payload).toEqual({ prompt: "Gentle jazz", language: "en" });
});
