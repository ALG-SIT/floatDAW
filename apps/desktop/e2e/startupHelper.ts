import type { Browser } from "webdriverio";

declare const browser: Browser;

/**
 * 初回起動時のProjectStartモーダル（"What would you like to make?"）が表示されている場合、
 * 実WebDriverクリックで空プロジェクトのボタンを押下し、
 * モーダルがDOM上から完全に消滅するまで待機します。
 * モーダルが表示されていない場合は何もしません。
 */
export async function dismissProjectStartModal(): Promise<void> {
  const backdrop = await browser.$(".project-start-backdrop");
  if (await backdrop.isExisting()) {
    // The user's locale may be Japanese; select the action, not its translated label.
    const emptyButton = await browser.$('[data-testid="project-start-blank"]');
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
