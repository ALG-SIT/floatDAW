/// <reference types="node" />
import { expect, test } from "@playwright/test";
import { mkdir, writeFile } from "node:fs/promises";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";
import type {} from "../src/remoteBackend";

declare global {
  interface Window {
    __controlCalls: Array<{ command: string; args: Record<string, unknown> }>;
    __holdControlBatch: boolean;
    __releaseControlBatch?: () => void;
  }
}
const tracks: TrackDetail[] = (["audio", "midi", "bus", "master"] as const).map(kind => ({
  track_id: kind, name: kind, kind, gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [],
}));
const measure = (e: Element) => {
  const s = getComputedStyle(e), r = e.getBoundingClientRect();
  const range = document.createRange(); range.selectNodeContents(e);
  const g = range.getBoundingClientRect();
  return { family: s.fontFamily, size: s.fontSize, weight: s.fontWeight, lineHeight: s.lineHeight,
    width: r.width, height: r.height, background: s.backgroundColor, color: s.color,
    glyphFits: g.x >= r.x && g.y >= r.y && g.right <= r.right && g.bottom <= r.bottom,
    pressed: e.getAttribute("aria-pressed"), disabled: (e as HTMLButtonElement).disabled };
};
function shape(row: ReturnType<typeof measure>) {
  return { family: row.family, size: row.size, weight: row.weight, lineHeight: row.lineHeight, width: row.width, height: row.height };
}
test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });
for (const width of [1440, 1000]) {
  test(`Header/Mixer/Inspector states and single dispatch at ${width}px (mocked IPC)`, async ({ page }, info) => {
    // ~1400 protocol round-trips (4 tracks x 3 surfaces x 2 buttons, each hovered,
    // focused, toggled and re-measured on every surface) with SwiftShader. CI
    // normally needs ~23s of the default 30s, and a runner ~1.6x slower across the
    // whole suite runs out of budget mid-loop or at the final screenshot. The
    // page is idle and stable there; the budget, not the product, is the limit.
    test.setTimeout(90_000);
    await page.setViewportSize({ width, height: 1100 });
    await installTauriFixture(page, { tracks });
    await page.addInitScript(() => {
      const ipc = window.__TAURI_INTERNALS__!, invoke = ipc.invoke;
      const values = new Map<string, Record<string, boolean>>();
      let armed: string | null = null, revision = 0;
      window.__controlCalls = []; window.__holdControlBatch = false;
      ipc.invoke = async (command, args = {}) => {
        if (command === "query_state") {
          const state = await invoke(command, args) as { revision: number; tracks: TrackDetail[]; recording: Record<string, unknown> };
          return { ...state, revision: Math.max(state.revision, revision), tracks: state.tracks.map(track => ({ ...track, ...values.get(track.track_id) })), recording: { ...state.recording, armed_track: armed } };
        }
        if (command === "arm_recording") {
          window.__controlCalls.push({ command, args }); armed = args.track as string | null; revision++; return null;
        }
        if (command === "apply_batch") {
          window.__controlCalls.push({ command, args });
          if (window.__holdControlBatch) await new Promise<void>(resolve => { window.__releaseControlBatch = resolve; });
          const batch = args.batch as { commands: Array<{ kind: string; payload: { track: string; value: { type: string; value: boolean } } }> };
          for (const entry of batch.commands) {
            if (entry.kind !== "set_track_param") continue;
            const { track, value } = entry.payload;
            values.set(track, { ...values.get(track), [value.type]: value.value });
          }
          return { revision: ++revision };
        }
        return invoke(command, args);
      };
    });
    await page.goto("/");
    await expect(page.locator(".track-channel-controls-header")).toHaveCount(4);
    await page.getByRole("tab", { name: "Mixer", exact: true }).click();
    const snapshots: unknown[] = [];
    const count = () => page.evaluate(() => window.__controlCalls.length);
    for (const [index, track] of tracks.entries()) {
      await page.locator(".track-header-title").getByText(track.name, { exact: true }).click();
      const surfaces = [page.locator(".track-channel-controls-header").nth(index), page.locator(".mixer-strips .track-channel-controls-compact").nth(index), page.locator(".browser-pane .inspector-strip:first-child .track-channel-controls-compact")];
      for (const [surfaceIndex, surface] of surfaces.entries()) {
        await expect(surface).toBeVisible();
        const pair = surface.locator(".channel-buttons > button:not(.record-arm, .input-monitor)");
        await expect(pair).toHaveCount(2);
        const normal = await pair.evaluateAll(nodes => nodes.map(e => ({ width: e.getBoundingClientRect().width, height: e.getBoundingClientRect().height })));
        for (const [buttonIndex, button] of (await pair.all()).entries()) {
          await button.scrollIntoViewIfNeeded();
          const initial = await button.evaluate(measure);
          await button.hover();
          expect(shape(await button.evaluate(measure))).toEqual(shape(initial));
          await button.focus();
          expect(shape(await button.evaluate(measure))).toEqual(shape(initial));
          const before = await count(), pressed = await button.getAttribute("aria-pressed");
          if (surfaceIndex === 0) await button.click();
          else await button.press("Enter"); // Space is intentionally reserved for transport by the app.
          await expect(button).toHaveAttribute("aria-pressed", pressed === "true" ? "false" : "true");
          expect(await count()).toBe(before + 1);
          const call = await page.evaluate(() => window.__controlCalls.at(-1));
          expect(call).toMatchObject({ command: "apply_batch", args: { batch: { commands: [{ kind: "set_track_param", payload: { track: track.track_id, value: { type: buttonIndex === 0 ? "mute" : "solo", value: pressed !== "true" } } }] } } });
          for (const other of surfaces) await expect(other.locator(".channel-buttons > button").nth(buttonIndex)).toHaveAttribute("aria-pressed", pressed === "true" ? "false" : "true");
          const active = await button.evaluate(measure);
          expect(shape(active)).toEqual(shape(initial)); expect(active.glyphFits).toBe(true);
          const box = (await button.boundingBox())!;
          expect(await page.evaluate(([x, y]) => !!document.elementFromPoint(x, y)?.closest(".channel-buttons > button"), [box.x + box.width / 2, box.y + box.height / 2])).toBe(true);
          snapshots.push({ track: track.kind, surface: surfaceIndex, label: await button.getAttribute("aria-label"), initial, afterToggle: active });
        }
        expect(normal[0]).toEqual(normal[1]);
      }
    }
    const header = page.locator(".track-channel-controls-header").first();
    const automation = header.getByTestId("automation-toggle");
    const beforeAutomation = await count();
    await automation.press("Enter");
    await expect(automation).toHaveAttribute("aria-pressed", "true");
    expect(await count()).toBe(beforeAutomation);
    const mute = header.locator(".channel-buttons > button").first();
    // Logic-style roles: mute is blue, solo yellow, automation uses the accent; they must stay distinct.
    await expect.configure({ soft: true }).poll(async () => (await automation.evaluate(measure)).background, { message: "A active differs from M active" }).not.toBe((await mute.evaluate(measure)).background);
    const record = header.locator(".record-arm"), beforeArm = await count();
    await record.click();
    await expect(record).toHaveAttribute("aria-pressed", "true");
    expect(await count()).toBe(beforeArm + 1);
    expect(await page.evaluate(() => window.__controlCalls.at(-1))).toMatchObject({ command: "arm_recording", args: { track: "audio" } });
    await expect(record.locator("svg")).toHaveAttribute("width", "10");
    const expectedRecordColor = await record.evaluate(e => {
      const probe = document.createElement("span"); probe.style.color = "var(--record-active-bg)"; e.append(probe);
      const color = getComputedStyle(probe).color; probe.remove(); return color;
    });
    await expect(record).toHaveCSS("background-color", expectedRecordColor);
    expect.soft(shape(await record.evaluate(measure))).toEqual(shape(await automation.evaluate(measure)));
    snapshots.push({ activeHeader: await header.locator(".track-channel-button").evaluateAll(nodes => nodes.map(e => ({ label: e.getAttribute("aria-label"), background: getComputedStyle(e).backgroundColor }))) });
    const buttons = page.locator(".track-channel-controls .channel-buttons > button");
    const enabledShapes = [];
    for (const button of await buttons.all()) enabledShapes.push(shape(await button.evaluate(measure)));
    await page.evaluate(() => { window.__holdControlBatch = true; });
    const beforeBusy = await mute.evaluate(measure);
    await mute.click(); await expect(mute).toBeDisabled();
    const busyCalls = await count();
    const disabledMetrics = [];
    for (const [index, button] of (await buttons.all()).entries()) {
      const row = await button.evaluate(measure); disabledMetrics.push(row);
      expect(row.disabled).toBe(true);
      expect(shape(row)).toEqual(enabledShapes[index]);
      expect(row.glyphFits).toBe(true);
    }
    expect(shape(await mute.evaluate(measure))).toEqual(shape(beforeBusy));
    const box = (await mute.boundingBox())!;
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    expect(await count()).toBe(busyCalls);
    snapshots.push({ disabled: disabledMetrics });
    const dir = process.env.FLOAT_CONTROL_EVIDENCE ?? info.outputDir;
    await mkdir(dir, { recursive: true });
    await writeFile(`${dir}/states-${width}.json`, JSON.stringify({ boundary: "mocked Tauri IPC / real production React and CSS / Chromium", snapshots, calls: await page.evaluate(() => window.__controlCalls) }, null, 2));
    await page.screenshot({ path: `${dir}/states-${width}.png`, fullPage: true });
    await page.evaluate(() => { window.__holdControlBatch = false; window.__releaseControlBatch?.(); });
    await expect(mute).toBeEnabled(); await expect(mute).toHaveAttribute("aria-pressed", "false");
    await page.screenshot({ path: `${dir}/active-${width}.png`, fullPage: true });
  });
}