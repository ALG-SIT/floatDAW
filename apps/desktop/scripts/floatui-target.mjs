/** Resolve an exact test id first, then a CSS/Playwright selector without interpolating it into CSS.
 * @param {import('@playwright/test').Page} page
 * @param {string} target
 */
export async function resolveTarget(page, target) {
  const testId = page.getByTestId(target);
  return await testId.count() ? testId : page.locator(target);
}
