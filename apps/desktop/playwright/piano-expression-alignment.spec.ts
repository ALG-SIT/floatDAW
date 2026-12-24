import { expect, test, type Locator } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { Batch, TrackDetail } from "../src/types";

const beat = 960_000;
const sourceStart = 2 * beat;
const notes = [0, 4 * beat].map((tick, index) => ({ start: tick + sourceStart, len: beat / 2, key: 60, velocity: 84 + index }));
const track: TrackDetail = {
  track_id: "keys", kind: "midi", name: "Keys", gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [{
    clip_id: "notes", placement: { type: "musical", start: 0 }, extent: { type: "musical", len: 16 * beat },
    fades: { fade_in: null, fade_out: null }, gain_db: 0,
    content: { type: "midi", value: { notes, local_start: sourceStart, local_len: 16 * beat,
      events: notes.flatMap(note => [
        { at: note.start, channel: 0, kind: { kind: "pitch_bend", value: 8192 } },
        { at: note.start, channel: 0, kind: { kind: "control_change", controller: 1, value: 64 } },
      ]),
    } },
  }],
};

const box = async (locator: Locator) => {
  const bounds = await locator.boundingBox();
  if (!bounds) throw new Error(`No bounds for ${locator}`);
  return bounds;
};

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

for (const theme of ["light", "dark"] as const) {
  test(`piano expression charts share the note axis and hit coordinates in ${theme} mode`, async ({ page }) => {
    const width = theme === "light" ? 1280 : 1024;
    await page.setViewportSize({ width, height: 720 });
    await page.emulateMedia({ colorScheme: theme });
    await installTauriFixture(page, { tracks: [track] });
    await page.addInitScript(() => {
      localStorage.setItem("float-bottom-height", "420");
      const ipc = window.__TAURI_INTERNALS__!;
      const invoke = ipc.invoke;
      const batches: unknown[] = [];
      ipc.invoke = async (command, args) => {
        if (command === "apply_batch") batches.push(args?.batch);
        if (command === "test_piano_batches") return batches;
        return invoke(command, args);
      };
    });
    await page.goto("/");
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    const clip = await box(page.locator('[data-clip-id="notes"]'));
    await page.mouse.click(clip.x + 30, clip.y + 12);
    await page.getByRole("tab", { name: "Piano Roll", exact: true }).click();

    const workspace = page.locator(".piano-roll-workspace");
    const grid = page.locator(".grid-notes-area");
    const velocity = page.locator(".velocity-timeline-wrapper");
    const controllers = page.locator(".cc-timeline-wrapper");
    const note = grid.locator(".grid-note");
    const velocityBar = velocity.locator(".velocity-bar");
    const eventNode = controllers.locator(".cc-event-node");
    const select = page.locator(".cc-selector-sidebar select").first();
    const openVelocity = page.getByRole("button", { name: "Velocity", exact: true });
    const openControllers = page.getByRole("button", { name: "CC / Pitch Bend", exact: true });
    const scroll = (locator: Locator) => locator.evaluate(element => element.scrollLeft);
    const maxScroll = (locator: Locator) => locator.evaluate(element => element.scrollWidth - element.clientWidth);
    const batches = async () => await page.evaluate(async () => await window.__TAURI_INTERNALS__!.invoke("test_piano_batches")) as Batch[];
    const screenshot = async (label: string) => {
      const path = process.env.FLOAT_PIANO_EVIDENCE;
      if (path) await page.screenshot({ path: `${path}/${theme}-${label}.png` });
    };

    await openVelocity.click();
    await expect(velocityBar.first()).toBeVisible();
    await screenshot("velocity");
    expect.soft((await box(velocity)).x).toBeCloseTo((await box(grid)).x, 1);
    expect.soft(await maxScroll(velocity)).toBe(await maxScroll(workspace));
    await openControllers.click();
    await expect(eventNode.first()).toBeVisible();
    await screenshot("bend");
    expect.soft((await box(controllers)).x).toBeCloseTo((await box(grid)).x, 1);
    expect.soft(await maxScroll(controllers)).toBe(await maxScroll(workspace));
    for (const option of ["pitch_bend", "channel_pressure", "program_change", "control_change", "pitch_bend"]) {
      await select.selectOption(option);
      expect.soft(await select.evaluate((element: HTMLSelectElement) => {
        const style = getComputedStyle(element);
        const context = document.createElement("canvas").getContext("2d")!;
        context.font = `${style.fontSize} ${style.fontFamily}`;
        return element.clientWidth - context.measureText(element.selectedOptions[0].text).width;
      })).toBeGreaterThanOrEqual(20); // room for native arrow and horizontal padding
    }
    // The first event's centre is on the time origin, with the value labels entirely to its left.
    expect.soft((await box(page.locator(".piano-pitch-axis"))).x + (await box(page.locator(".piano-pitch-axis"))).width).toBeLessThan((await box(controllers)).x);
    const firstNode = await box(eventNode.first());
    await page.mouse.click((await box(grid)).x + 1, firstNode.y + firstNode.height / 2);
    await expect.soft(eventNode.first()).toHaveClass(/selected/);

    const viewport = await box(workspace);
    await page.mouse.move(viewport.x + 240, viewport.y + 30);
    const beforeZoom = (await box(grid)).width;
    await page.keyboard.down("Control");
    await page.mouse.wheel(0, -160);
    await page.keyboard.up("Control");
    await expect.poll(async () => (await box(grid)).width).toBeGreaterThan(beforeZoom);

    await workspace.evaluate(element => { element.scrollLeft = 650; });
    await expect.poll(() => scroll(controllers)).toBe(650);

    // Real horizontal wheel input from the expression chart also moves the main grid.
    const chart = await box(controllers);
    await page.mouse.move(chart.x + 120, chart.y + 15);
    await page.mouse.wheel(45, 0);
    await expect.poll(() => scroll(workspace)).toBeGreaterThan(650);
    await expect.poll(() => scroll(controllers)).toBe(await scroll(workspace));

    const targetNote = await box(note.last());
    const pixelsPerBeat = targetNote.width * 2; // fixture notes are a half beat long
    await page.mouse.click(targetNote.x + 3, targetNote.y + targetNote.height / 2);
    await expect(note.last()).toHaveClass(/selected/);
    await openVelocity.click();
    await expect.poll(() => scroll(velocity)).toBe(await scroll(workspace));
    const targetBar = await box(velocityBar.last());
    expect(targetBar.x + targetBar.width / 2).toBeCloseTo(targetNote.x, 1);
    await page.mouse.move(targetNote.x, targetBar.y + 8);
    await page.mouse.down();
    await page.mouse.move(targetNote.x, targetBar.y - 4);
    await page.mouse.up();
    await expect.poll(batches).toContainEqual(expect.objectContaining({ commands: [
      { kind: "set_note_velocity", payload: { clip: "notes", from: [notes[1]], velocity: expect.any(Number) } },
    ] }));
    const velocityEdit = (await batches()).flatMap(batch => batch.commands).find(command => command.kind === "set_note_velocity");
    expect(velocityEdit?.payload.velocity).toBeGreaterThan(notes[1].velocity);

    await openControllers.click();
    for (const kind of ["control_change", "pitch_bend"]) {
      await select.selectOption(kind);
      const targetNode = await box(eventNode.last());
      expect(targetNode.x + targetNode.width / 2).toBeCloseTo(targetNote.x, 1);
      await page.mouse.click(targetNote.x, targetNode.y + targetNode.height / 2);
      await expect(eventNode.last()).toHaveClass(/selected/);
      await screenshot(`${kind}-zoomed`);
      // Double-click an empty snapped quarter exactly one beat to the right of the note.
      await page.mouse.dblclick(targetNote.x + pixelsPerBeat, targetNode.y + targetNode.height / 2);
      await expect.poll(batches).toContainEqual(expect.objectContaining({ commands: [
        { kind: "add_midi_events", payload: { clip: "notes", events: [
          { at: sourceStart + 5 * beat, channel: 0, kind: expect.objectContaining({ kind }) },
        ] } },
      ] }));
      const destination = targetNote.x + pixelsPerBeat / 2;
      await page.mouse.move(targetNote.x, targetNode.y + targetNode.height / 2);
      await page.mouse.down();
      await page.mouse.move(destination, targetNode.y + targetNode.height / 2 - 8);
      const draft = await box(eventNode.last());
      expect(draft.x + draft.width / 2).toBeCloseTo(destination, 1);
      const chartLeft = (await box(controllers.locator(".cc-event-area"))).x;
      const curve = (await controllers.locator("path").getAttribute("d"))!;
      expect(Number(curve.match(/H ([\d.]+) V [\d.]+ H ([\d.]+) V/)?.[2]) + chartLeft).toBeCloseTo(destination, 1);
      await page.mouse.up();
      await expect.poll(async () => (await batches()).flatMap(batch => batch.commands)).toContainEqual({
        kind: "move_midi_events",
        payload: { clip: "notes", indices: [kind === "pitch_bend" ? 2 : 3], delta_ticks: beat / 2 },
      });
      // The fixture records the move without applying it, so the chart holds the moved event for a few
      // frames, then reverts it and clears the selection. Wait for that before the next lane is clicked.
      await expect.poll(async () => (await eventNode.last().boundingBox())?.x ?? NaN).toBeCloseTo(targetNode.x, 1);
    }
    // Resize while zoomed and scrolled, then exercise both charts at the right edge.
    await page.setViewportSize({ width: width + 40, height: 664 });
    await expect.poll(() => maxScroll(controllers)).toBe(await maxScroll(workspace));
    const end = await maxScroll(workspace);
    await workspace.evaluate(element => { element.scrollLeft = element.scrollWidth; });
    await expect.poll(() => scroll(controllers)).toBe(end);
    await openVelocity.click();
    await expect.poll(() => scroll(velocity)).toBe(end);
    expect(await scroll(workspace)).toBe(end);
    const velocityViewport = await box(velocity);
    await page.mouse.move(velocityViewport.x + 120, velocityViewport.y + 15);
    await page.mouse.wheel(-45, 0);
    await expect.poll(() => scroll(workspace)).toBeLessThan(end);
    await expect.poll(() => scroll(velocity)).toBe(await scroll(workspace));
  });
}
