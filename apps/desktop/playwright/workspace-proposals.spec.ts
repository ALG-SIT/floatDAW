import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";

test("workspace readouts omit missing score metadata and show confirmed save time", async ({ page }) => {
  await installTauriFixture(page, { has_unsaved_changes: true, backend: {
    state: "running", detail: "", events: [], sr_mode: { is_resampled: true, device_sr: 96_000, project_sr: 48_000 },
    actual_sample_rate: 96_000, actual_buffer_size: 256,
  } });
  await page.goto("/");
  const display = page.locator(".transport-display");
  await expect(display.getByRole("spinbutton", { name: "BPM" })).toHaveValue("120");
  await expect(display).toContainText("0:00.0");
  await expect(display).not.toContainText("4/4");
  await expect(display.locator(".transport-key")).toHaveCount(0);
  const status = page.locator(".status-bar");
  await expect(status.locator(".status-audio-readout")).toContainText("96 kHz256 frames≈ 2.7 ms");
  await expect(status.locator("time")).toHaveCount(0);
  await page.getByRole("button", { name: /Empty project/ }).click();
  await runNativeMenuCommand(page, "project.save");
  await expect(status.locator("time")).toHaveAttribute("datetime", /T/);
  await expect(status.getByRole("button", { name: "Commands", exact: true })).toHaveAttribute("aria-keyshortcuts", "Meta+K Control+K");
});
