import { expect, type Page } from "@playwright/test";

/** Open the on-demand right dock through its visible toolbar control. */
export async function openContextPanel(page: Page) {
  const pane = page.locator(".ai-pane");
  await expect(page.locator(".project-start")).toBeHidden();
  if (!(await pane.isVisible())) await page.locator(".context-toggle").click();
  await expect(pane).toBeVisible();
  return pane;
}
