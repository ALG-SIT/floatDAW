import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { SendRoute, TrackDetail } from "../src/types";

function track(track_id: string, name: string, kind: TrackDetail["kind"]): TrackDetail {
  return { track_id, name, kind, gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] };
}

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("mixer sends stay on one row and commit via drag or keyboard in a 360px dock", async ({ page }) => {
  const buses = Array.from({ length: 5 }, (_, index) => track(`bus-${index}`, index === 0 ? "Reverb" : `Bus ${index}`, "bus"));
  const sends: SendRoute[] = buses.map(({ track_id: destination }) => ({ source: "keys", destination, gain: -12, enabled: true, pre_fader: false }));
  await installTauriFixture(page, { tracks: [track("keys", "Keys", "audio"), ...buses, track("master", "Master", "master")], sends });
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "360"));
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__") as { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
    const invoke = ipc.invoke;
    let route: SendRoute | undefined;
    let revision = 0;
    ipc.invoke = async (command, args = {}) => {
      if (command === "apply_batch") {
        const batch = args.batch as { commands: { kind: string; payload: SendRoute }[] };
        const edit = batch.commands.find(cmd => cmd.kind === "upsert_send");
        if (edit) { route = edit.payload; return { revision: ++revision }; }
      }
      if (command === "query_state" && route) {
        const state = await invoke(command, args) as { revision: number; sends: SendRoute[] };
        return { ...state, revision, sends: state.sends.map(send => send.source === route?.source && send.destination === route.destination ? route : send) };
      }
      return invoke(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const strip = page.locator(".channel-strip").first();
  await expect(strip.locator(".mixer-routing summary, .send-expand")).toHaveCount(0);
  const rows = strip.locator(".mixer-send-row");
  await expect(rows).toHaveCount(5);
  await expect(page.locator(".channel-strip").nth(1).locator(".add-send-select")).toHaveValue("");
  const list = strip.locator(".sends-list");
  expect(await list.evaluate(node => node.scrollHeight)).toBeGreaterThan(await list.evaluate(node => node.clientHeight));
  expect((await strip.locator(".fader-travel").boundingBox())!.height).toBeGreaterThan(55);
  const slider = rows.first().getByRole("slider", { name: /Reverb/ });
  await expect(slider).toHaveAttribute("aria-valuetext", "-12.0 dB");
  const box = (await slider.boundingBox())!;
  await page.mouse.move(box.x + box.width / 3, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 3, box.y + box.height / 2 + 60, { steps: 4 });
  await page.mouse.up();
  await expect(slider).toHaveAttribute("aria-valuetext", "-27.0 dB");
  await slider.press("ArrowRight");
  await expect(slider).toHaveAttribute("aria-valuetext", "-26.9 dB");
  await slider.dblclick();
  const amount = rows.first().locator(".send-db-input");
  await amount.fill("-13.2");
  await amount.press("Enter");
  await expect(slider).toHaveAttribute("aria-valuetext", "-13.2 dB");
  await rows.first().locator(".send-route").hover();
  await rows.first().locator(".send-power").click();
  await expect(rows.first().locator(".send-power")).toHaveAttribute("aria-pressed", "false");
  await slider.click({ button: "right" });
  const dialog = page.getByRole("dialog", { name: "Reverb" });
  await expect(dialog).toBeVisible();
  await dialog.locator(".send-pre-toggle").click();
  await expect(dialog.locator(".send-pre-toggle")).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("Escape");
  await expect(slider).toBeFocused();
});
