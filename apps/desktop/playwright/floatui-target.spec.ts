import { expect, test } from "@playwright/test";
import { resolveTarget } from "../scripts/floatui-target.mjs";

test("floatui resolves quoted CSS for click/fill and exact test ids", async ({ page }) => {
  await page.setContent(`<button aria-label="Bass, Solo" onclick="this.textContent='Selected'">Solo</button><input aria-label="Track name"><input data-testid="track-name">`);
  await (await resolveTarget(page, 'button[aria-label="Bass, Solo"]')).click();
  await expect(page.getByRole("button")).toHaveText("Selected");
  await (await resolveTarget(page, 'input[aria-label="Track name"]')).fill('Bass');
  await expect(page.getByLabel("Track name")).toHaveValue("Bass");
  await (await resolveTarget(page, 'track-name')).fill('Exact id');
  await expect(page.getByTestId("track-name")).toHaveValue("Exact id");
  await page.getByTestId("track-name").evaluate(el => el.setAttribute('data-testid', 'quote"and\\slash'));
  await (await resolveTarget(page, 'quote"and\\slash')).fill('Escaped id');
  await expect(page.getByTestId('quote"and\\slash')).toHaveValue('Escaped id');
});
