import { expect, type Page } from "@playwright/test";

/** Open the on-demand right dock through its visible toolbar control. */
export async function openContextPanel(page: Page) {
  const pane = page.locator(".ai-pane");
  await expect(page.locator(".project-start")).toBeHidden();
  if (!(await pane.isVisible())) await page.locator(".context-toggle").click();
  await expect(pane).toBeVisible();
  return pane;
}

/** Dispatch a native menu action through the fixture's registered Tauri listener. */
export async function runNativeMenuCommand(page: Page, action: string): Promise<void> {
  await page.evaluate(async (nativeAction) => {
    await window.__TAURI_INTERNALS__!.invoke("test_emit_native_menu", { action: nativeAction });
  }, action);
}
