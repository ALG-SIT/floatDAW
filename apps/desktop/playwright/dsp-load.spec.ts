import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

async function boot(page: Page, arrival: boolean) {
  await installTauriFixture(page, {
    backend: { state: "running", detail: "", events: [], actual_buffer_size: 240, actual_sample_rate: 48000, sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 } },
    transport: { playing: true, position_sample: 0, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 1 },
  });
  await page.addInitScript(arrival => {
    const api = window.__TAURI_INTERNALS__;
    const original = api.invoke;
    const metrics = { callback_timing_kind: arrival ? "ArrivalInterval" : "ProcessingDuration", callback_median_ns: 1_000_000, callback_p99_ns: 3_600_000, callback_worst_ns: 4_000_000, xrun_count: 2 };
    api.invoke = async (command, args) => command === "get_audio_runtime_metrics" ? metrics : original(command, args);
  }, arrival);
  await page.goto("/");
  const setup = page.locator(".project-start");
  await setup.getByRole("button", { name: "Close", exact: true }).click();
  await expect(setup).toBeHidden();
}

test("shows measured DSP load, resets display count, and opens buffer settings", async ({ page }) => {
  await boot(page, false);
  const meter = page.getByRole("button", { name: /DSP.*72%.*Dropouts 2/ });
  await meter.click();
  const details = page.getByRole("region", { name: "Audio processing load" });
  await expect(details).toContainText("P99 3.60 ms");
  await details.getByRole("button", { name: "Reset count" }).click();
  await expect(page.getByRole("button", { name: /DSP.*72%.*Dropouts 0/ })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(details).toHaveCount(0);
  const trigger = page.getByRole("button", { name: /DSP.*72%/ });
  await expect(trigger).toBeFocused();
  await trigger.click();
  await details.getByRole("button", { name: "Change buffer…" }).click();
  await expect(page.getByRole("dialog")).toContainText(/Buffer Size/i);
});

test("does not present arrival spacing as DSP load", async ({ page }) => {
  await boot(page, true);
  await page.getByRole("button", { name: /DSP.*—.*Dropouts 2/ }).click();
  await expect(page.getByRole("region", { name: "Audio processing load" })).toContainText("Arrival interval");
  await expect(page.locator(".dsp-load-band")).toHaveCount(0);
});
