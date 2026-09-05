import type { Browser } from "webdriverio";

declare const browser: Browser;

/**
 * 初回起動時のProjectStartモーダル（"What would you like to make?"）が表示されている場合、
 * Playwright (project-workflow.spec.ts) と同様に実WebDriverクリックで "Empty project" ボタンを押下し、
 * モーダルがDOM上から完全に消滅するまで待機します。
 * モーダルが表示されていない場合は何もしません。
 */
export async function dismissProjectStartModal(): Promise<void> {
  const backdrop = await browser.$(".project-start-backdrop");
  if (await backdrop.isExisting()) {
    // section.project-start 内の "Empty project" ボタンを特定
    let emptyButton = await browser.$(
      "//section[contains(@class, 'project-start')]//button[contains(., 'Empty project')]",
    );
    if (!(await emptyButton.isExisting())) {
      emptyButton = await browser.$("button*=Empty project");
    }
    await emptyButton.waitForClickable({ timeout: 10_000 });
    await emptyButton.click();

    // モーダルが非表示/アンマウントされるのを待機
    await browser.waitUntil(
      async () => {
        const el = await browser.$(".project-start-backdrop");
        return !(await el.isExisting());
      },
      {
        timeout: 10_000,
        timeoutMsg: "ProjectStart modal backdrop was not dismissed after clicking Empty project",
      },
    );
  }
}
