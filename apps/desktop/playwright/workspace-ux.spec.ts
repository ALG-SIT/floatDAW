import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";
import type { TrackDetail } from "../src/types";
import { mkdirSync } from "node:fs";
import { resolve } from "node:path";

test.use({ viewport: { width: 1280, height: 800 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("embedded browser reserves editor space and panel dividers preserve the pointer grab offset", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.setViewportSize({ width: 1400, height: 900 });
  await page.addInitScript(() => localStorage.setItem("float-browser-width", "300"));
  await page.goto("/");
  const emptyProjectButton = page.getByRole("button", { name: /^Empty project/ });
  if (await emptyProjectButton.count()) await emptyProjectButton.click();
  const browserToggle = page.getByRole("button", { name: "Browser", exact: true });
  if (!(await page.locator(".browser-pane").isVisible())) await browserToggle.click();

  const browser = page.locator(".browser-pane");
  const editor = page.locator(".editor-pane");
  await expect(browser).toBeVisible();
  await expect(browser).toHaveCSS("position", "static");
  let [browserBox, editorBox] = await Promise.all([browser.boundingBox(), editor.boundingBox()]);
  expect(browserBox).not.toBeNull(); expect(editorBox).not.toBeNull();
  expect(browserBox!.x + browserBox!.width).toBeLessThanOrEqual(editorBox!.x);
  expect(editorBox!.width).toBeGreaterThanOrEqual(520);

  const leftSplitter = page.locator(".resizer-left");
  const splitterBox = (await leftSplitter.boundingBox())!;
  const beforeWidth = Number(await leftSplitter.getAttribute("aria-valuenow"));
  const grabX = splitterBox.x + splitterBox.width * 0.8;
  const grabY = splitterBox.y + splitterBox.height / 2;
  await page.mouse.move(grabX, grabY);
  await page.mouse.down();
  await page.mouse.move(grabX + 20, grabY);
  await page.mouse.up();
  await expect(leftSplitter).toHaveAttribute("aria-valuenow", String(beforeWidth + 20));
  expect(await page.evaluate(() => localStorage.getItem("float-browser-width"))).toBe(String(beforeWidth + 20));

  await page.locator(".bottom-dock").getByRole("tab", { name: "Mixer", exact: true }).click();
  const bottomSplitter = page.locator(".resizer-bottom");
  const bottomDock = page.locator(".bottom-dock");
  await expect(bottomDock).toBeVisible();
  const [dividerBox, dockBox] = await Promise.all([bottomSplitter.boundingBox(), bottomDock.boundingBox()]);
  const timelineBox = await page.locator(".timeline-viewport").boundingBox();
  expect(timelineBox).not.toBeNull(); expect(dividerBox).not.toBeNull(); expect(dockBox).not.toBeNull();
  expect(dividerBox!.height).toBe(8);
  expect(dockBox!.y - (dividerBox!.y + dividerBox!.height)).toBe(0);
  expect(dockBox!.y - (timelineBox!.y + timelineBox!.height)).toBe(8);
  const screenshotPath = resolve(process.cwd(), "../..", "tmp", "ux-review", "embedded-browser-panels.png");
  mkdirSync(resolve(screenshotPath, ".."), { recursive: true });
  await page.screenshot({ path: screenshotPath });
});

test("shared dock tabs use roving focus, Home/End navigation and matching selected styles", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  const emptyProjectButton = page.getByRole("button", { name: /^Empty project/ });
  if (await emptyProjectButton.count()) await emptyProjectButton.click();
  if (!await page.locator(".browser-pane").isVisible()) await page.getByRole("button", { name: "Browser", exact: true }).click();

  const browserTabs = page.locator(".browser-tabs [role=tab]");
  await expect(browserTabs).toHaveCount(3);
  const sectionsTab = page.getByRole("tab", { name: "Sections", exact: true });
  await browserTabs.nth(0).focus();
  await page.keyboard.press("End");
  await expect(sectionsTab).toHaveAttribute("aria-selected", "true");
  await expect(sectionsTab).toBeFocused();
  await page.keyboard.press("ArrowLeft");
  await expect(page.getByRole("tab", { name: "Loops", exact: true })).toBeFocused();
  await page.keyboard.press("Home");
  await expect(page.getByRole("tab", { name: "Inspector", exact: true })).toBeFocused();
  await expect(page.getByRole("tab", { name: "Inspector", exact: true })).toHaveAttribute("aria-selected", "true");

  await page.setViewportSize({ width: 1488, height: 1000 });
  await page.locator(".context-toggle").click();
  await expect(page.locator(".context-tabs")).toBeVisible();
  await page.locator(".bottom-dock").getByRole("tab", { name: "Mixer", exact: true }).click();
  await page.mouse.move(640, 5);
  const signature = async (selector: string) => page.locator(selector).evaluate(node => {
    const style = getComputedStyle(node);
    return [style.minHeight, style.paddingTop, style.paddingRight, style.paddingBottom, style.paddingLeft,
      style.borderBottomWidth, style.borderBottomStyle, style.borderBottomColor, style.backgroundColor,
      style.color, style.fontSize, style.fontWeight].join("|");
  });
  const browserSelector = ".browser-tabs [role=tab][aria-selected=true]";
  const contextSelector = ".context-tabs [role=tab][aria-selected=true]";
  const editorSelector = ".deck-tabs [role=tab][aria-selected=true]";
  const matchingStyles = async () => {
    const [browserStyle, contextStyle, editorStyle] = await Promise.all([signature(browserSelector), signature(contextSelector), signature(editorSelector)]);
    return browserStyle === contextStyle && contextStyle === editorStyle;
  };
  await expect.poll(matchingStyles).toBe(true);
  const browserStyle = await signature(browserSelector);
  const contextStyle = await signature(contextSelector);
  const editorStyle = await signature(editorSelector);
  expect(contextStyle).toBe(browserStyle);
  expect(editorStyle).toBe(browserStyle);

  await expect(sectionsTab).toBeVisible();
  await sectionsTab.click();
  await expect(sectionsTab).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(".context-tabs")).toBeVisible();
  await expect(page.locator(".bottom-dock").getByRole("tab", { name: "Mixer", exact: true })).toHaveAttribute("aria-selected", "true");
  const screenshotPath = resolve(process.cwd(), "../..", "tmp", "ux-review", "embedded-browser-panels.png");
  mkdirSync(resolve(screenshotPath, ".."), { recursive: true });
  await page.screenshot({ path: screenshotPath });
});

const track: TrackDetail = {
  track_id: "piano", kind: "midi", name: "Piano", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [{
    clip_id: "notes", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 15_360_000 },
    content: { type: "midi", value: { notes: [], events: [], local_start: 0, local_len: 15_360_000 } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
  }],
};

async function selectClip(page: import("@playwright/test").Page) {
  const clip = await page.locator('[data-clip-id="notes"]').boundingBox();
  await page.mouse.click(clip!.x + 30, clip!.y + 12);
}

test("lower editor preserves its saved height, collapses from its own keyboard focus and restores its size", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  const mixerDockHeight = (await page.locator(".bottom-dock").boundingBox())!.height;
  await selectClip(page);
  await page.getByRole("tab", { name: "Piano Roll", exact: true }).click();
  const savedDockHeight = (await page.locator(".bottom-dock").boundingBox())!.height;
  // Switching to the piano roll keeps the shared dock height.
  expect(savedDockHeight).toBe(mixerDockHeight);
  expect((await page.locator(".timeline-section").boundingBox())!.height).toBeGreaterThanOrEqual(80);
  expect((await page.locator(".piano-roll-workspace").boundingBox())!.height).toBeGreaterThanOrEqual(150);
  await page.locator(".piano-roll-workspace").focus();
  await page.keyboard.press("ControlOrMeta+j");
  await expect(page.locator(".dock-content")).toBeHidden();
  await expect(page.getByRole("button", { name: "Show editor", exact: true })).toBeFocused();
  await page.keyboard.press("ControlOrMeta+j");
  await expect(page.locator(".dock-content")).toBeVisible();
  expect((await page.locator(".bottom-dock").boundingBox())!.height).toBe(savedDockHeight);
  await page.setViewportSize({ width: 1280, height: 720 });
  expect((await page.locator(".piano-roll-workspace").boundingBox())!.height).toBeGreaterThan(100);
  await page.screenshot({ path: "../../tmp/ux-review/after-midi.png" });
});

test("workspace toolbar reflows within a compact responsive header and menu actions remain reachable", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  await runNativeMenuCommand(page, "project.save");
  await expect(page.locator('.status-save [role="status"]')).toHaveText("Saved");
  await runNativeMenuCommand(page, "view.settings");
  await expect(page.getByRole("dialog", { name: "Settings", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await runNativeMenuCommand(page, "transport.export");
  await expect(page.locator(".export-audio-dialog")).toBeVisible();
  await page.keyboard.press("Escape");
  expect((await page.locator(".workspace-toolbar").boundingBox())!.height).toBeLessThan(65);
  await page.setViewportSize({ width: 960, height: 720 });
  const toolbar = page.locator(".workspace-toolbar");
  const viewportWidth = page.viewportSize()!.width;
  const buttonBoxes = await toolbar.getByRole("button").evaluateAll(nodes => nodes.map(node => {
    const { x, y, width, height } = node.getBoundingClientRect();
    return { x, y, width, height };
  }));
  expect(buttonBoxes.length).toBeGreaterThan(0);
  for (const box of buttonBoxes) {
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(viewportWidth);
    expect(box.y).toBeGreaterThanOrEqual(0);
    expect(box.y + box.height).toBeLessThanOrEqual(720);
  }
  for (let left = 0; left < buttonBoxes.length; left++) {
    for (let right = left + 1; right < buttonBoxes.length; right++) {
      const a = buttonBoxes[left];
      const b = buttonBoxes[right];
      const overlapX = Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x);
      const overlapY = Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y);
      expect(overlapX > 1 && overlapY > 1).toBe(false);
    }
  }
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBe(0);
});

test("expression lanes are exclusive, restore horizontal alignment and return space when collapsed", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  // The dock height is shared by every tab; start from a tall saved height instead of a piano-only resize.
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "560"));
  await page.goto("/");
  await selectClip(page);
  await page.getByRole("tab", { name: "Piano Roll", exact: true }).click();
  const savedDockHeight = (await page.locator(".bottom-dock").boundingBox())!.height;
  expect(savedDockHeight).toBeGreaterThanOrEqual(520);
  const workspace = page.locator(".piano-roll-workspace");
  const velocity = page.getByRole("button", { name: "Velocity", exact: true });
  const controllers = page.getByRole("button", { name: "CC / Pitch Bend", exact: true });
  await expect(velocity).toHaveAttribute("aria-expanded", "false");
  await expect(controllers).toHaveAttribute("aria-expanded", "false");
  await expect(page.locator(".piano-velocity-lane")).toBeHidden();
  await expect(page.locator(".piano-cc-pb-lane")).toBeHidden();
  const collapsedHeight = (await workspace.boundingBox())!.height;
  await velocity.click();
  await expect(velocity).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator(".piano-velocity-lane")).toBeVisible();
  await expect(page.locator(".piano-cc-pb-lane")).toBeHidden();
  expect(collapsedHeight - (await workspace.boundingBox())!.height).toBeGreaterThanOrEqual(90);
  await workspace.evaluate(node => { node.scrollLeft = 400; node.dispatchEvent(new Event("scroll", { bubbles: true })); });
  await expect.poll(() => page.locator(".velocity-timeline-wrapper").evaluate(node => node.scrollLeft)).toBe(400);
  await controllers.click();
  await expect(velocity).toHaveAttribute("aria-expanded", "false");
  await expect(controllers).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator(".piano-velocity-lane")).toBeHidden();
  await expect(page.locator(".piano-cc-pb-lane")).toBeVisible();
  await expect.poll(() => page.locator(".cc-timeline-wrapper").evaluate(node => node.scrollLeft)).toBe(400);
  await velocity.click();
  await expect(page.locator(".piano-cc-pb-lane")).toBeHidden();
  await expect.poll(() => page.locator(".velocity-timeline-wrapper").evaluate(node => node.scrollLeft)).toBe(400);
  // WebKit does not focus buttons on pointer click; check focus retention for keyboard activation.
  await velocity.press("Enter");
  await expect(velocity).toHaveAttribute("aria-expanded", "false");
  await expect(controllers).toHaveAttribute("aria-expanded", "false");
  await expect(page.locator(".piano-velocity-lane")).toBeHidden();
  expect((await workspace.boundingBox())!.height).toBe(collapsedHeight);
  expect((await page.locator(".bottom-dock").boundingBox())!.height).toBe(savedDockHeight);
  await expect(velocity).toBeFocused();
  await page.screenshot({ path: "../../tmp/ux-review/after-midi-collapsed.png" });
});

test("meters keep reading stopped output and decay after silence", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let reads = 0;
    internals.invoke = async (command, args) => {
      if (command === "query_track_meters") return [{ track_id: "piano", peak_l: ++reads <= 2 ? 0.8 : 0, peak_r: reads <= 2 ? 0.8 : 0 }];
      if (command === "test_meter_reads") return reads;
      return invoke(command, args);
    };
  });
  await page.goto("/");
  const meter = page.locator(".track-header .peak-meter");
  await expect(meter).toBeVisible();
  await expect.poll(() => page.evaluate(async () => Number(await window.__TAURI_INTERNALS__!.invoke("test_meter_reads")))).toBeGreaterThan(4);
  await expect(meter.locator("i").first()).toHaveCSS("width", "0px");
  // The header meter lives behind the gain fader; its held peak disappears once it has decayed.
  await expect(meter.locator(".peak-meter-hold")).toHaveCount(0);
});

test("plugin picker preserves card positions and stays open when its catalog scrolls", async ({ page }) => {
  const effects = ["float.synth", "float.chorus"].map((id, index) => ({ id: `fx-${index}`, stable_slot_id: `fx-${index}`, plugin_id: { backend: "built_in" as const, id }, enabled: true, params: index === 1 ? { rate_hz: 1, depth_ms: 6, voices: 3, mix: 0.4, feedback: 0.1, phase: 0 } : {}, state_ref: null, latency_samples: 0 }));
  await installTauriFixture(page, { tracks: [{ ...track, effects }] });
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const addEffect = page.locator(".mixer-strips").getByRole("button", { name: "+ Add Effect", exact: true });
  await addEffect.scrollIntoViewIfNeeded();
  const card = page.locator(".mixer-strips .effect-insert-group .insert-slot").first();
  const before = await card.boundingBox();
  expect(before?.height).toBe(21);
  const content = page.locator(".dock-content");
  expect(await content.evaluate(node => node.scrollHeight - node.clientHeight)).toBeLessThan(2);
  await addEffect.click();
  const picker = page.locator(".plugin-ux-picker");
  await expect(picker).toBeVisible();
  expect(await card.boundingBox()).toEqual(before);
  const menu = picker.locator(".catalog-pane").first();
  expect((await menu.boundingBox())?.width).toBe(179);
  await menu.screenshot({ path: "../../tmp/ux-review/picker.png" });
  await menu.getByText("Delay", { exact: true }).hover();
  const products = picker.locator(".catalog-pane").nth(1);
  await expect(products).toBeVisible();
  expect((await products.boundingBox())!.x).toBe((await menu.boundingBox())!.x + 176);
  await products.getByText("Stereo Delay", { exact: true }).hover();
  await expect(picker.getByText("Stereo", { exact: true })).toBeVisible();
  await page.screenshot({ path: "../../tmp/ux-review/cascade.png" });
  await picker.locator("input").fill("Delay");
  await expect(products).toBeHidden();
  await picker.locator("input").fill("");
  await page.setViewportSize({ width: 900, height: 220 });
  await menu.evaluate(node => { node.scrollTop = 50; });
  expect(await menu.evaluate(node => node.scrollTop)).toBeGreaterThan(0);
  await page.setViewportSize({ width: 1280, height: 720 });
  await expect(picker).toBeVisible();
  await picker.locator("input").press("Escape");
  await expect(picker).toBeHidden();
  await expect(addEffect).toBeFocused();
  await addEffect.click();
  await picker.locator("input").press("Control+j");
  await expect(picker).toBeHidden();
  await expect(page.getByRole("button", { name: "Show editor", exact: true })).toBeFocused();
  await page.getByRole("button", { name: "Show editor", exact: true }).click();
  await expect(picker).toBeHidden();
  await addEffect.click();
  await page.keyboard.press("Escape");
  await expect(picker).toBeHidden();
  await runNativeMenuCommand(page, "project.save");
  await expect(page.locator('.status-save [role="status"]')).toHaveText("Saved");
  await page.screenshot({ path: "../../tmp/ux-review/after-devices.png" });
});

test("region wheel scrolls lower tracks, scrollbar fades and native horizontal navigation works", async ({ page }) => {
  await installTauriFixture(page, { tracks: Array.from({ length: 12 }, (_, index) => ({ ...track, track_id: `track-${index}`, name: `Track ${index}`, clips: track.clips.map(clip => ({ ...clip, clip_id: `clip-${index}` })) })) });
  await page.goto("/");
  const viewport = page.locator(".timeline-viewport");
  const region = (await page.locator('[data-clip-id="clip-0"]').boundingBox())!;
  await page.mouse.move(region.x + 100, region.y + 20);
  await page.mouse.wheel(0, 400);
  await expect.poll(() => viewport.evaluate(node => node.scrollTop)).toBeGreaterThan(100);
  await expect(viewport).toHaveClass(/scroll-active/);
  await expect(viewport).not.toHaveClass(/scroll-active/);
  expect(await viewport.evaluate(node => getComputedStyle(node).scrollbarWidth)).toBe("none");
  await expect(page.locator(".overlay-scrollbar-track.vertical")).not.toHaveClass(/is-visible/);
  await runNativeMenuCommand(page, "view.zoom_in");
  const bar = page.getByRole("scrollbar", { name: "Horizontal timeline scroll", exact: true });
  await expect(bar).toBeAttached();
  await expect(bar).toHaveAttribute("aria-orientation", "horizontal");
  await expect(bar).toHaveAttribute("aria-valuemin", "0");
  await expect.poll(async () => Number(await bar.getAttribute("aria-valuemax"))).toBeGreaterThan(0);
  await expect.poll(async () => Number(await bar.getAttribute("aria-valuenow"))).toBeGreaterThanOrEqual(0);
  await bar.focus();
  await bar.press("End");
  await expect.poll(async () => Number(await bar.getAttribute("aria-valuenow"))).toBeGreaterThan(0);
  await bar.press("Home");
  await expect(bar).toHaveAttribute("aria-valuenow", "0");
  await expect(bar).toBeFocused();
  await page.screenshot({ path: "../../tmp/ux-review/after-scroll.png" });

  await runNativeMenuCommand(page, "view.zoom_fit");
  await expect(bar).toHaveAttribute("aria-valuemax", "0");
  const canvas = page.locator(".timeline-overlay");
  await canvas.dispatchEvent("wheel", { metaKey: true, deltaY: -40, bubbles: true, cancelable: true });
  await expect.poll(async () => Number(await bar.getAttribute("aria-valuemax"))).toBeGreaterThan(0);
  await runNativeMenuCommand(page, "view.zoom_out");
  await runNativeMenuCommand(page, "view.zoom_out");
  await expect(bar).toHaveAttribute("aria-valuemax", "0");

  // WKWebView reports pinch as GestureEvents; Chromium reports ctrl+wheel.
  // Start from the fitted view: zoom-out can go past fit, so one pinch step
  // from there may not yet create horizontal overflow.
  await runNativeMenuCommand(page, "view.zoom_fit");
  await expect(bar).toHaveAttribute("aria-valuemax", "0");
  await canvas.evaluate(node => {
    for (const [type, scale] of [["gesturestart", 1], ["gesturechange", 1.2], ["gestureend", 1.2]] as const) {
      node.dispatchEvent(Object.assign(new MouseEvent(type, { clientX: node.getBoundingClientRect().x + 80, bubbles: true, cancelable: true }), { scale }));
    }
  });
  await expect.poll(async () => Number(await bar.getAttribute("aria-valuemax"))).toBeGreaterThan(0);
  await runNativeMenuCommand(page, "view.zoom_fit");
  await expect(bar).toHaveAttribute("aria-valuemax", "0");
  await canvas.dispatchEvent("wheel", { ctrlKey: true, deltaY: -40, bubbles: true, cancelable: true });
  await expect.poll(async () => Number(await bar.getAttribute("aria-valuemax"))).toBeGreaterThan(0);
});

test("timeline context menu stays inside the window at the lower right and dismisses with Escape", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto("/");
  const bounds = (await page.locator('[data-clip-id="notes"]').boundingBox())!;
  await page.mouse.click(bounds.x + bounds.width - 10, bounds.y + bounds.height - 5, { button: "right" });
  const menu = page.locator(".timeline-context-menu");
  await expect(menu).toBeVisible();
  const box = (await menu.boundingBox())!;
  expect(box.x + box.width).toBeLessThanOrEqual(1272);
  expect(box.y + box.height).toBeLessThanOrEqual(792);
  expect(await menu.evaluate(node => node.parentElement === document.body)).toBe(true);
  await menu.locator("button").first().press("Escape");
  await expect(menu).toBeHidden();
});

test("mixer controls remain reachable in the short dock with sends always listed", async ({ page }) => {
  const effects = Array.from({ length: 6 }, (_, index) => ({ id: `mix-fx-${index}`, stable_slot_id: `mix-fx-${index}`, plugin_id: { backend: "built_in" as const, id: "float.chorus" }, enabled: true, params: {}, state_ref: null, latency_samples: 0 }));
  await installTauriFixture(page, { tracks: [{ ...track, effects }, { ...track, track_id: "master", name: "Master", kind: "master", clips: [] }] });
  // Exercise a genuinely short dock, independent of the default dock height.
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "280"));
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const strips = page.locator(".mixer-strips");
  await expect.poll(() => strips.evaluate(node => node.scrollHeight > node.clientHeight)).toBe(true);
  await strips.evaluate(node => { node.scrollTop = node.scrollHeight; });
  await expect(strips.locator(".channel-buttons").last()).toBeInViewport();
  await expect(strips.locator(".strip-name").last()).toBeInViewport();
  // Sends are always listed one per row; there is no disclosure triangle to open them.
  await expect(page.locator(".mixer-routing summary")).toHaveCount(0);
  await expect(page.locator(".mixer-routing .mixer-sends").first()).toBeVisible();
  await page.screenshot({ path: "../../tmp/ux-review/after-mixer.png" });
});

