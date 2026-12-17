import { writeFile } from "node:fs/promises";
import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { SendRoute, TrackDetail } from "../src/types";

function track(track_id: string, name: string, kind: TrackDetail["kind"]): TrackDetail {
  return { track_id, name, kind, gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] };
}

async function reflectSendEdits(page: Page) {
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
}

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("mixer sends stay on one row and commit via drag or keyboard in a 360px dock", async ({ page }) => {
  const buses = Array.from({ length: 5 }, (_, index) => track(`bus-${index}`, index === 0 ? "Reverb" : `Bus ${index}`, "bus"));
  const sends: SendRoute[] = buses.map(({ track_id: destination }) => ({ source: "keys", destination, gain: -12, enabled: true, pre_fader: false }));
  await installTauriFixture(page, { tracks: [track("keys", "Keys", "audio"), ...buses, track("master", "Master", "master")], sends });
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "360"));
  await reflectSendEdits(page);
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const strip = page.locator(".channel-strip").first();
  await expect(strip.locator(".mixer-routing summary, .send-expand")).toHaveCount(0);
  const rows = strip.locator(".mixer-send-row");
  await expect(rows).toHaveCount(5);
  const add = page.locator(".channel-strip").nth(1).locator(".send-menu-add");
  await expect(rows.first().locator(".send-route")).toHaveCSS("width", "61px");
  await expect(rows.first().locator(".send-dial")).toHaveCSS("width", "21px");
  await expect(add).toHaveCSS("width", "20px");
  await add.click();
  const search = page.getByRole("searchbox", { name: "Search buses" });
  await expect(search).toBeFocused();
  await search.fill("Bus 3 →");
  await expect(page.locator(".send-choice")).toHaveCount(1);
  await search.press("Escape");
  await expect(add).toBeFocused();
  await rows.first().locator(".send-path").click();
  await page.locator(".send-menu-buses").hover();
  const branch = page.locator(".send-menu-branch");
  await expect(branch.locator(".send-choice")).toHaveCount(5);
  await expect(branch.locator(".send-choice").nth(1)).toBeDisabled();
  const mainBox = (await page.locator(".send-menu").first().boundingBox())!;
  expect((await branch.boundingBox())!.x).toBeGreaterThanOrEqual(mainBox.x + mainBox.width - 3);
  const choice = branch.locator(".send-choice:enabled").first();
  await choice.hover();
  const parent = page.locator(".send-menu-buses");
  await expect(parent).toHaveAttribute("aria-expanded", "true");
  await expect.poll(() => choice.evaluate(node => {
    const trigger = document.querySelector(".send-menu-buses");
    return trigger && getComputedStyle(trigger).backgroundColor === getComputedStyle(node).backgroundColor;
  })).toBe(true);
  await page.screenshot({ path: "../../tmp/ux-review/send-cascade.png", animations: "disabled" });
  await page.keyboard.press("Escape");
  await expect(branch).toHaveCount(0);
  await page.keyboard.press("Escape");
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
for (const theme of ["dark", "light"] as const) {
  test(`shared send frames and inspector routing (${theme})`, async ({ page }, info) => {
    await page.emulateMedia({ colorScheme: theme });
    const buses = ["Reverb", "Delay", "Room", "Hall"].map(name => track(name, name, "bus"));
    const sends = ["keys", "lead"].flatMap(source => buses.slice(0, source === "keys" ? 3 : 1)
      .map(({ track_id: destination }) => ({ source, destination, gain: -12, enabled: true, pre_fader: false })));
    await installTauriFixture(page, { tracks: [track("keys", "Keys", "audio"), track("lead", "Lead", "audio"), ...buses, track("master", "Master", "master")], sends });
    await reflectSendEdits(page);
    await page.goto("/");
    await page.getByRole("tab", { name: "Mixer", exact: true }).click();
    const metrics = [];
    for (const [index, name] of ["Keys", "Lead", "Reverb"].entries()) {
      await page.locator(".track-header-title").getByText(name, { exact: true }).click();
      for (const surface of [".inspector-strips", ".mixer-strips"]) {
        const bank = page.locator(surface);
        const frame = bank.locator(".mixer-sends").nth(surface === ".inspector-strips" ? 0 : index);
        const rows = frame.locator(".mixer-send-row");
        await expect(rows).toHaveCount([3, 1, 0][index]);
        const add = frame.locator(".send-menu-add");
        await frame.scrollIntoViewIfNeeded();
        const box = (await frame.boundingBox())!;
        const plus = (await add.boundingBox())!;
        metrics.push({ surface, name, box, plus });
        expect(box.height).toBe(54);
        expect(plus.y - box.y).toBe(1);
        expect(box.x + box.width - plus.x - plus.width).toBe(1);
        await expect(frame).toHaveCSS("border-width", "1px");
        if (index === 0) {
          await rows.last().scrollIntoViewIfNeeded();
          await expect(rows.last()).toBeInViewport({ ratio: 1 });
          expect(await add.boundingBox()).toEqual(plus);
          await expect(bank.locator(".master-detail-dock summary")).toBeVisible();
        }
        await bank.screenshot({ path: info.outputPath(`${theme}-${surface}-${name}.png`) });
      }
    }
    await page.locator(".track-header-title").getByText("Keys", { exact: true }).click();
    const inspector = page.getByTestId("ci-track-panel");
    await inspector.getByRole("tab", { name: "Sends" }).click();
    const row = inspector.locator(".device-send-item").first();
    await expect(row).toHaveCSS("height", "24px");
    await expect(row.locator(".send-dest-name")).toHaveText("Reverb");
    await expect(row.locator(".knob-value")).toHaveText("-12 dB");
    await expect(inspector.locator('.add-send-select option[value="Reverb"]')).toBeDisabled();
    await expect(inspector.locator('.add-send-select option[value="Hall"]')).toBeEnabled();
    await inspector.screenshot({ path: info.outputPath(`${theme}-detail.png`) });
    for (const selector of [".send-enable-toggle", ".send-dest-name", ".knob", ".send-pre-toggle", ".send-bus-route", ".send-remove-btn"]) {
      const box = (await row.locator(selector).boundingBox())!;
      metrics.push({ selector, box });
      expect(Math.abs(box.y + box.height / 2 - (await row.boundingBox())!.y - 12)).toBeLessThan(1);
    }
    await writeFile(info.outputPath("geometry.json"), JSON.stringify(metrics, null, 2));
    await row.locator(".knob").dblclick();
    await expect(row.locator(".knob-value-input")).toBeFocused();
    await row.locator(".knob-value-input").press("Escape");
    await row.locator(".send-enable-toggle").click();
    await expect(row.locator(".send-enable-toggle")).toHaveAttribute("aria-pressed", "false");
    await row.locator(".send-pre-toggle").click();
    await expect(row.locator(".send-pre-toggle")).toHaveAttribute("aria-pressed", "true");
  });
}
