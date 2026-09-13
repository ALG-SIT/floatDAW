import type { Browser } from "webdriverio";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

declare const browser: Browser;

const ARTIFACTS =
  process.env.FLOAT_E2E_ARTIFACTS ??
  resolve(import.meta.dirname, "../../../artifacts/ui-runs/startup-hub");

async function screenshot(name: string): Promise<void> {
  mkdirSync(resolve(ARTIFACTS, "screenshots"), { recursive: true });
  await browser.saveScreenshot(resolve(ARTIFACTS, "screenshots", `${name}.png`));
}

async function clickTab(tab: string): Promise<void> {
  await browser.$(`.startup-hub-nav button:nth-child(${tab})`).click();
}

describe("projectless startup hub", () => {
  before(async () => {
    await browser.$('[data-testid="startup-hub"]').waitForExist({ timeout: 15000 });
    await screenshot("01-home");
  });

  afterEach(async function () {
    if (this.currentTest?.state === "failed") {
      await screenshot("failure");
      writeFileSync(resolve(ARTIFACTS, "failure-dom.html"), await browser.getPageSource());
      writeFileSync(resolve(ARTIFACTS, "failure-focus.json"), JSON.stringify(await browser.execute(() => document.activeElement?.outerHTML)));
    }
  });

  it("shows project choices as a web hub", async () => {
    expect(await browser.$('[data-testid="action-new-project"]').isDisplayed()).toBe(true);
    expect(await browser.$('[data-testid="action-open-project"]').isDisplayed()).toBe(true);
    expect(await browser.$('[data-testid="tab-pane-home"]').isDisplayed()).toBe(true);
  });

  it("navigates recent, templates, and samples tabs", async () => {
    await clickTab("2");
    expect(await browser.$('[data-testid="tab-pane-recent"]').isDisplayed()).toBe(true);
    await screenshot("02-recent");
    await clickTab("3");
    expect(await browser.$('[data-testid="tab-pane-templates"]').isDisplayed()).toBe(true);
    await screenshot("03-templates");
    await clickTab("4");
    expect(await browser.$('[data-testid="tab-pane-samples"]').isDisplayed()).toBe(true);
    await screenshot("04-samples");
  });

  it("opens projectless settings and reaches audio/plugins", async () => {
    await browser.$(".startup-hub-settings-btn").click();
    const dialog = await browser.$('[role="dialog"][aria-labelledby="settings-dialog-title"]');
    await dialog.waitForDisplayed({ timeout: 5000 });
    const focused = await browser.execute(() =>
      document.activeElement?.getAttribute("data-tab"),
    );
    expect(focused).toBe("general");
    await browser.$('[role="tab"][data-tab="audio"]').click();
    expect(await browser.$("#settings-audio-panel").isDisplayed()).toBe(true);
    await screenshot("05-audio-settings");
    await browser.$('[role="tab"][data-tab="plugins"]').click();
    expect(await browser.$("#settings-plugins-panel").isDisplayed()).toBe(true);
    await screenshot("06-plugin-settings");
    await browser.keys(["Escape"]);
    await dialog.waitForDisplayed({ reverse: true, timeout: 5000 });
    expect(await browser.$('[data-testid="startup-hub"]').isDisplayed()).toBe(true);
  });

  it("keeps keyboard focus inside the settings dialog", async () => {
    await browser.$(".startup-hub-settings-btn").click();
    const dialog = await browser.$('[role="dialog"][aria-labelledby="settings-dialog-title"]');
    await dialog.waitForDisplayed({ timeout: 5000 });
    await browser.keys(["Tab"]);
    const inside = await browser.execute(() =>
      Boolean(document.activeElement?.closest('[role="dialog"]')),
    );
    expect(inside).toBe(true);
    // The prior test covers Escape dismissal; use the concrete close control here
    // so this test isolates focus containment from native key dispatch timing.
    await browser.$('[role="dialog"] .modal-close').click();
    await dialog.waitForDisplayed({ reverse: true, timeout: 5000 });
  });
});
