import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

const memberClip = (clip_id: string, start: number): TrackDetail["clips"][number] => ({
  clip_id, gain_db: 0, placement: { type: "absolute", start }, extent: { type: "samples", len: 48_000 },
  fades: { fade_in: null, fade_out: null },
  content: { type: "midi", value: { local_start: 0, local_len: 1_920_000, notes: [{ start: 0, len: 960_000, key: 60, velocity: 90 }] } },
});
const evidence = process.env.FLOAT_LAYOUT_EVIDENCE;
test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });
const track = (name: string, kind: TrackDetail["kind"] = "audio"): TrackDetail => ({ track_id: name, name, kind, gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] });
for (const width of [1440, 960]) {
  test.describe(`${width}px`, () => {
    test.beforeEach(async ({ page }) => {
      await page.setViewportSize({ width, height: 1000 });
      await installTauriFixture(page, { tracks: [track("Group", "bus"), { ...track("Drums", "midi"), clips: [memberClip("drums", 0)] }, { ...track("Bass", "midi"), clips: [memberClip("bass", 24_000)] }], track_groups: [{ bus: "Group", members: ["Drums", "Bass"], collapsed: false }] });
      await page.addInitScript(() => {
        localStorage.setItem("float-bottom-height", "150");
        const ipc = window.__TAURI_INTERNALS__!;
        const original = ipc.invoke;
        let collapsed = false;
        let revision = 0;
        ipc.invoke = async (command, args = {}) => {
          const result = await original(command, args);
          if (command === "apply_batch") {
            const batch = args.batch as { commands: Array<{ kind: string; payload: { collapsed?: boolean } }> };
            for (const entry of batch.commands) if (entry.kind === "set_track_group_collapsed") { collapsed = entry.payload.collapsed === true; revision++; }
          }
          if (command === "query_state") return { ...(result as object), revision, track_groups: [{ bus: "Group", members: ["Drums", "Bass"], collapsed }] };
          return result;
        };
      });
      await page.goto("/");
      await expect(page.locator(".track-header")).toHaveCount(3);
    });
    test("blank group title space toggles without taking over name interactions", async ({ page }) => {
      const header = page.locator('.track-header[data-track-id="Group"]');
      const title = header.locator(".track-header-title");
      const name = title.locator("strong");
      const nameText = await name.evaluate(el => {
        const range = document.createRange();
        range.selectNodeContents(el);
        return range.getBoundingClientRect().toJSON();
      });
      const box = (await title.boundingBox())!;
      const blankX = box.x + box.width - 12;
      expect(blankX).toBeGreaterThan(nameText.right);
      await page.mouse.click(blankX, nameText.y + nameText.height / 2);
      await expect(page.getByRole("button", { name: "Expand group", exact: true })).toBeVisible();
      await expect(page.locator(".track-header")).toHaveCount(1);
      await page.mouse.click(blankX, nameText.y + nameText.height / 2);
      await expect(page.locator(".track-header")).toHaveCount(3);
      await page.mouse.click(nameText.x + 4, nameText.y + nameText.height / 2);
      await expect(header).toHaveClass(/selected/);
      await page.mouse.dblclick(nameText.x + 4, nameText.y + nameText.height / 2);
      await expect(header.getByRole("textbox")).toHaveValue("Group");
      await expect(page.locator(".track-header")).toHaveCount(3);
    });
    test("status divider reaches both viewport edges", async ({ page }) => {
      const box = (await page.locator(".status-bar").boundingBox())!;
      console.log(JSON.stringify({ width, status: box }));
      expect(box.x).toBeCloseTo(0, 0);
      expect(box.x + box.width).toBeCloseTo(width, 0);
    });
    test("group title and every child control fit without overlap; collapse round trips", async ({ page }) => {
      for (const header of await page.locator(".track-header").all()) {
        const geometry = await header.evaluate(el => {
          const bounds = el.getBoundingClientRect();
          const controls = Array.from(el.querySelectorAll<HTMLElement>(".track-header-title > button, .track-header-title strong, .knob-body, .track-header-controls button, .track-header-controls select"))
            .filter(node => !node.matches(".knob"))
            .map(node => ({ label: node.getAttribute("aria-label") ?? node.className, ...node.getBoundingClientRect().toJSON() }));
          return { bounds: bounds.toJSON(), controls };
        });
        console.log(JSON.stringify({ width, geometry }));
        expect(geometry.bounds).toMatchObject({ width: 135, height: 57 });
        for (const control of geometry.controls) {
          expect(control.x).toBeGreaterThanOrEqual(geometry.bounds.x);
          expect(control.right).toBeLessThanOrEqual(geometry.bounds.right - 1);
          expect(control.bottom).toBeLessThanOrEqual(geometry.bounds.bottom);
        }
        const collapse = header.getByRole("button", { name: "Collapse group", exact: true });
        if (await collapse.count()) expect(await collapse.boundingBox()).toMatchObject({ width: 18, height: 18 });
        // Fader, pan dial and channel buttons never overlap each other.
        const boxes = await header.locator(".knob-body, .track-header-controls .track-channel-button").evaluateAll(nodes => nodes.map(n => n.getBoundingClientRect().toJSON()));
        for (let i = 0; i < boxes.length; i++) for (let j = i + 1; j < boxes.length; j++) {
          const a = boxes[i], b = boxes[j];
          expect(a.right <= b.left + .5 || b.right <= a.left + .5 || a.bottom <= b.top + .5 || b.bottom <= a.top + .5).toBe(true);
        }
      }
      if (evidence) await page.screenshot({ path: `${evidence}/layout-${width}.png` });
      await page.getByRole("button", { name: "Collapse group", exact: true }).click();
      await expect(page.locator(".track-header")).toHaveCount(1);
      const groupRegion = page.locator('[data-group-preview="Group"]');
      await expect(groupRegion).toHaveCount(1);
      await expect(groupRegion.locator("strong")).toHaveText("Group");
      await expect(page.locator("[data-clip-id]")).toHaveCount(0);
      const preview = (await groupRegion.boundingBox())!;
      const header = (await page.locator('.track-header[data-track-id="Group"]').boundingBox())!;
      expect(preview.y - header.y).toBeCloseTo(2);
      expect(preview.height).toBe(53);
      await page.mouse.click(preview.x + 20, preview.y + 30);
      await expect(groupRegion).not.toHaveClass(/selected/);
      if (evidence) await page.screenshot({ path: `${evidence}/collapsed-${width}.png` });
      await page.getByRole("button", { name: "Expand group", exact: true }).click();
      await expect(page.locator(".track-header")).toHaveCount(3);
      await expect(groupRegion).toHaveCount(0);
      await expect(page.locator("[data-clip-id]")).toHaveCount(2);
    });
    test("menu stays at the pointer when its scroll container moves, including body zoom", async ({ page }) => {
      await page.evaluate(() => {
        document.body.style.zoom = "1.25";
        const viewport = document.querySelector<HTMLElement>(".timeline-viewport")!;
        const spacer = document.createElement("div");
        spacer.style.height = "1200px";
        viewport.append(spacer);
        viewport.scrollTop = 40;
      });
      const header = page.locator(".track-header").nth(1);
      const box = (await header.boundingBox())!;
      await page.mouse.click(box.x + 25, box.y + 10, { button: "right" });
      const menu = page.getByRole("menu");
      await expect(menu).toBeVisible();
      const before = (await menu.boundingBox())!;
      expect(Math.abs(before.x - box.x - 25)).toBeLessThanOrEqual(1);
      expect(Math.abs(before.y - box.y - 10)).toBeLessThanOrEqual(1);
      await page.evaluate(() => { document.querySelector(".timeline-viewport")!.scrollTop += 30; });
      await expect.poll(async () => (await header.boundingBox())!.y).toBeLessThan(box.y);
      const after = (await menu.boundingBox())!;
      expect(after.x).toBeCloseTo(before.x, 0);
      expect(after.y).toBeCloseTo(before.y, 0);
    });
    for (const zoom of [1, 1.25, 0.8]) test(`pointer menu uses client coordinates at zoom ${zoom} and clamps at edges`, async ({ page }) => {
      await page.evaluate(zoom => { document.documentElement.style.zoom = String(zoom); }, zoom);
      const header = page.locator(".track-header").first();
      await header.scrollIntoViewIfNeeded();
      const box = (await header.boundingBox())!;
      const pointer = { x: box.x + 35, y: box.y + 12 };
      await page.mouse.click(pointer.x, pointer.y, { button: "right" });
      const menu = page.getByRole("menu");
      await expect(menu).toBeVisible();
      const bounds = (await menu.boundingBox())!;
      console.log(JSON.stringify({ width, zoom, pointer, menu: bounds }));
      expect(Math.abs(bounds.x - pointer.x)).toBeLessThanOrEqual(1);
      expect(Math.abs(bounds.y - pointer.y)).toBeLessThanOrEqual(1);
      if (evidence) await page.screenshot({ path: `${evidence}/pointer-${width}-${zoom}.png` });
      await page.keyboard.press("Escape");
      // A real right click at the viewport edge exercises the same public DOM handler.
      await page.evaluate(() => { const header = document.querySelector<HTMLElement>(".track-header")!; header.style.position = "fixed"; header.style.right = "0"; header.style.bottom = "0"; header.style.zIndex = "100"; });
      await page.mouse.click(width - 2, 998, { button: "right" });
      await expect(menu).toBeVisible();
      const edge = (await menu.boundingBox())!;
      expect(edge.x).toBeGreaterThanOrEqual(7.5);
      expect(edge.y).toBeGreaterThanOrEqual(7.5);
      expect(edge.x + edge.width).toBeLessThanOrEqual(width - 7.5);
      expect(edge.y + edge.height).toBeLessThanOrEqual(992.5);
      if (evidence) await page.screenshot({ path: `${evidence}/menu-${width}-${zoom}.png` });
    });
  });
}
