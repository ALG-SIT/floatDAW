import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { openContextPanel } from "./workspaceHelpers";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test.beforeEach(async ({ page }) => {
  await installTauriFixture(page);
});

test("creates an audio track through the visible UI and supports undo/redo", async ({ page }) => {
  const pageErrors: string[] = [];
  page.on("pageerror", (error) => pageErrors.push(error.message));

  await page.goto("/");
  const trackStatus = page.getByTestId("statusbar-tracks");
  await expect(trackStatus).toHaveAttribute("data-track-count", "0");
  await expect(page.getByTestId("empty-timeline-prompt")).toBeVisible();

  // A first-run project opens the guided start dialog. Dismiss it through its
  // own visible action before interacting with the arrangement underneath.
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await page.getByTestId("add-track").click();
  await page.getByTestId("add-track-audio-choice").click();
  await expect(trackStatus).toHaveAttribute("data-track-count", "1");
  await expect(trackStatus).toHaveAttribute("data-revision", "1");
  await expect(page.locator(".track-header-title").getByText("Audio 1", { exact: true })).toBeVisible();

  // The input source belongs to the armed track only; an unarmed header shows the arm button instead.
  await expect(page.locator(".track-header").getByLabel("Input for Audio 1")).toHaveCount(0);
  await expect(page.locator(".mixer-strips").getByRole("combobox", { name: "Input for Audio 1" })).toHaveCount(1);
  const [headerBounds, armBounds] = await Promise.all([
    page.locator(".track-header").boundingBox(),
    page.locator(".track-header").getByRole("button", { name: "Arm Audio 1", exact: true }).boundingBox(),
  ]);
  expect(headerBounds).not.toBeNull();
  expect(armBounds).not.toBeNull();
  expect(armBounds!.x).toBeGreaterThanOrEqual(headerBounds!.x);
  expect(armBounds!.x + armBounds!.width).toBeLessThanOrEqual(headerBounds!.x + headerBounds!.width);

  // At the compact viewport used by the browser test, the Context Dock and
  // library share a side-panel slot. A contextual action must reveal its
  // destination instead of changing a panel that is currently hidden.
  await openContextPanel(page);
  await expect(page.locator(".partner-panel")).toBeVisible();

  await page.getByRole("button", { name: "Undo" }).click();
  await expect(trackStatus).toHaveAttribute("data-track-count", "0");

  await page.getByRole("button", { name: "Redo" }).click();
  await expect(trackStatus).toHaveAttribute("data-track-count", "1");
  expect(pageErrors).toEqual([]);
});
