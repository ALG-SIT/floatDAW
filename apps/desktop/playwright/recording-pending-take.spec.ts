import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

test.use({ viewport: { width: 1280, height: 800 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const track = (id: string): TrackDetail => ({
  track_id: id, kind: "audio", name: id, gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [],
} as unknown as TrackDetail);

test("a pending recording take is committed by the record control, never restarted", async ({ page }) => {
  // The stopped take failed its revision check: recording is false, the owner is kept.
  await installTauriFixture(page, { tracks: [track("Voice")], recording: {
    recording: false, recording_session_id: "take-1", armed_track: "Voice", input_source: null, input_level: 0,
    received_note: null, preview_frames: 0, dropped_samples: 0, count_in_bars: 0,
  } });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const originalInvoke = internals.invoke;
    const calls: string[] = [];
    internals.invoke = async (command, args) => {
      if (command === "stop_recording" || command === "start_recording") {
        calls.push(command);
        return null;
      }
      if (command === "test_recording_calls") return calls;
      return originalInvoke(command, args);
    };
  });
  await page.goto("/");
  const record = page.locator(".transport-record");
  await expect(record).toHaveClass(/pending/);
  await expect(record).toBeEnabled();
  await record.click();
  await expect.poll(() => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_recording_calls"))).toEqual(["stop_recording"]);
});
