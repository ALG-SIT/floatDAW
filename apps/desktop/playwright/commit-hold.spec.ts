import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { SendRoute, TrackDetail } from "../src/types";

// 確定直後に編集前の状態が見えないこと。バックエンドの反映を100ms遅らせ、
// 離した（確定した）直後からrAFごとにDOMの値を採取して、編集前の値が一度も出ないことを確かめる。

function track(track_id: string, name: string, kind: TrackDetail["kind"]): TrackDetail {
  return { track_id, name, kind, gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] };
}

const LATENCY_MS = 100;

/** apply_batch を遅延させ、センド量と改名を query_state に反映する疑似バックエンド。 */
async function delayedBackend(page: Page) {
  await page.addInitScript((latency) => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__") as { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
    const invoke = ipc.invoke;
    let route: SendRoute | undefined;
    const names: Record<string, string> = {};
    let revision = 0;
    ipc.invoke = async (command, args = {}) => {
      if (command === "apply_batch") {
        const batch = args.batch as { commands: { kind: string; payload: Record<string, unknown> }[] };
        const send = batch.commands.find(cmd => cmd.kind === "upsert_send");
        const rename = batch.commands.find(cmd => cmd.kind === "rename_track");
        if (send || rename) {
          await new Promise(resolve => setTimeout(resolve, latency));
          if (send) route = send.payload as unknown as SendRoute;
          if (rename) names[rename.payload.track as string] = rename.payload.name as string;
          return { revision: ++revision };
        }
      }
      if (command === "query_state" && (route || Object.keys(names).length > 0)) {
        const state = await invoke(command, args) as { revision: number; sends: SendRoute[]; tracks: TrackDetail[] };
        return {
          ...state, revision,
          sends: state.sends.map(send => route && send.source === route.source && send.destination === route.destination ? route : send),
          tracks: state.tracks.map(item => names[item.track_id] ? { ...item, name: names[item.track_id] } : item),
        };
      }
      return invoke(command, args);
    };
  }, LATENCY_MS);
}

/** ページ内でrAFごとに`read`の値を採取し始める。`stop()`で配列を受け取る。 */
async function startSampling(page: Page, selector: string, read: string) {
  await page.evaluate(([sel, expr]) => {
    const samples: string[] = [];
    const w = window as unknown as { __samples: string[]; __sampling: boolean };
    w.__samples = samples; w.__sampling = true;
    const tick = () => {
      const node = document.querySelector(sel);
      if (node) samples.push(new Function("node", `return ${expr}`)(node) as string);
      if (w.__sampling) requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }, [selector, read]);
}
async function stopSampling(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const w = window as unknown as { __samples: string[]; __sampling: boolean };
    w.__sampling = false;
    return w.__samples;
  });
}

test.use({ viewport: { width: 1440, height: 900 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("センド量を離した直後から反映まで、編集前の量が1フレームも出ない", async ({ page }) => {
  const bus = track("bus-0", "Reverb", "bus");
  const sends: SendRoute[] = [{ source: "keys", destination: "bus-0", gain: -12, enabled: true, pre_fader: false }];
  await installTauriFixture(page, { tracks: [track("keys", "Keys", "audio"), bus, track("master", "Master", "master")], sends });
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "360"));
  await delayedBackend(page);
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const slider = page.locator(".mixer-send-row").first().getByRole("slider", { name: /Reverb/ });
  await expect(slider).toHaveAttribute("aria-valuetext", "-12.0 dB");
  const box = (await slider.boundingBox())!;
  await page.mouse.move(box.x + box.width / 3, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 3, box.y + box.height / 2 + 60, { steps: 4 });
  await expect(slider).toHaveAttribute("aria-valuetext", "-27.0 dB");
  await startSampling(page, ".mixer-send-row [role=slider], .mixer-send-row input[type=range]", "node.getAttribute('aria-valuetext')");
  await page.mouse.up();
  await page.waitForTimeout(LATENCY_MS * 6);
  const samples = await stopSampling(page);
  expect(samples.length).toBeGreaterThan(2);
  expect(samples.filter(value => value === "-12.0 dB")).toHaveLength(0);
  expect(new Set(samples)).toEqual(new Set(["-27.0 dB"]));
});

test("トラック名の変更を確定してから反映まで、旧名が1フレームも出ない", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("keys", "Keys", "audio"), track("master", "Master", "master")], sends: [] });
  await delayedBackend(page);
  await page.goto("/");
  const title = page.locator(".track-header").first().locator("strong").first();
  await expect(title).toHaveText("Keys");
  await title.dblclick();
  const input = page.locator(".track-header").first().getByRole("textbox");
  await input.fill("Piano");
  // 入力中は見出しが入力欄に替わるので、ほかのトラックの見出しを拾わないよう対象トラックに絞る。
  await startSampling(page, '.track-header[data-track-id="keys"] strong', "node.textContent");
  await input.press("Enter");
  await page.waitForTimeout(LATENCY_MS * 6);
  const samples = await stopSampling(page);
  expect(samples.length).toBeGreaterThan(2);
  expect(samples.filter(value => value === "Keys")).toHaveLength(0);
  expect(new Set(samples)).toEqual(new Set(["Piano"]));
  await expect(title).toHaveText("Piano");
});
