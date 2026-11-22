import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test.use({ viewport: { width: 1280, height: 800 } });

test("transport and panel toggles share an icon-button row", async ({ page }) => {
  await installTauriFixture(page);
  await page.goto("/");
  await expect(page.locator(".workspace-toolbar")).toBeVisible();
  const boxes = await page.locator([
    ".transport-main > button", ".transport-loop", ".transport-metronome",
    ".transport-actions > button", ".topbar-actions > button",
  ].join(", ")).evaluateAll(buttons => buttons.map(button => {
    const rect = button.getBoundingClientRect();
    return { height: rect.height, width: rect.width, center: rect.y + rect.height / 2 };
  }));
  expect(boxes).toHaveLength(11);
  for (const box of boxes) {
    expect(box.height).toBeCloseTo(box.width, 0);
    expect(box.height).toBeCloseTo(boxes[0].height, 0);
    expect(box.center).toBeCloseTo(boxes[0].center, 0);
  }
});
