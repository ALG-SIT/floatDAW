import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { Batch, DesktopState, TrackDetail } from "../src/types";

test.use({ viewport: { width: 1440, height: 1000 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });
const track = (id: string, kind: TrackDetail["kind"] = "audio"): TrackDetail => ({ track_id: id, name: id, kind, gain_db: 0, pan: 0, mute: id === "B", solo: false, effects: [], plugin_health: [], automation: [], clips: [] });
async function setup(page: Page) {
  const initial: DesktopState = {
    project_path: "/tmp/playwright-track-selection.floatproj", load_notice: null,
    revision: 0, has_unsaved_changes: false, sample_rate: 48_000, tempo_bpm: 120,
    tempo_changes: [{ id: "tempo-0", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" }],
    meter_segments: [{ id: "meter-0", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } }],
    tracks: [track("Return", "bus"), track("A"), track("Master", "master"), track("B", "midi"), track("C", "midi")],
    sends: [], markers: [], history: [], prior_history: [], prior_history_truncated: false,
    can_undo: false, can_redo: false,
    transport: { playing: false, position_sample: 0, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 0.7 },
    backend: { state: "running", detail: "Track selection fixture", events: [], sr_mode: { is_resampled: false, device_sr: 48_000, project_sr: 48_000 } },
    media_issues: [],
    recording: { recording: false, armed_track: null, input_source: null, input_level: 0, received_note: null, preview_frames: 0, monitor_dropped_events: 0, monitor_forward_failures: 0, dropped_samples: 0, count_in_bars: 0 },
  };
  await installTauriFixture(page, initial);
  await page.addInitScript((initial: DesktopState) => {
    const ipc = window.__TAURI_INTERNALS__!;
    const original = ipc.invoke;
    // Own one complete snapshot from initialization; overlapping startup queries
    // must not race to reset it after an edit.
    let state = structuredClone(initial);
    const calls: Array<{ command: string; args: Record<string, unknown> }> = [];
    let rejectNext = false;
    ipc.invoke = async (command, args = {}) => {
      if (command === "test_calls") return structuredClone(calls);
      if (command === "test_reject_next") { rejectNext = true; return null; }
      if (command === "test_change_project") { state.project_path += "-other"; state.revision++; return null; }
      if (command === "test_delete_track") { state.tracks = state.tracks.filter(t => t.track_id !== args.id); state.revision++; return null; }
      if (command === "query_state") {
        return structuredClone(state);
      }
      if (command === "apply_batch" || command === "confirm_destructive" || command === "duplicate_tracks") {
        calls.push({ command, args });
        if (rejectNext) { rejectNext = false; throw new Error("Test atomic refusal"); }
        if (args.baseRevision !== state.revision) throw new Error("Test stale revision");
        const next = structuredClone(state);
        if (command === "duplicate_tracks") {
          const ids = args.trackIds as string[];
          for (const id of ids) {
            const source = next.tracks.find(t => t.track_id === id);
            if (!source || source.kind === "master") throw new Error("Invalid duplicate target");
            next.tracks.push({ ...structuredClone(source), track_id: crypto.randomUUID(), name: `${source.name} copy` });
          }
        } else {
          for (const entry of (args.batch as Batch).commands) {
            if (entry.kind === "set_track_param") {
              const target = next.tracks.find(t => t.track_id === entry.payload.track)!;
              if (entry.payload.value.type === "mute") target.mute = entry.payload.value.value;
              if (entry.payload.value.type === "solo") target.solo = entry.payload.value.value;
            }
            if (entry.kind === "insert_effect") {
              const target = next.tracks.find(t => t.track_id === entry.payload.track)!;
              target.effects.push({ id: entry.payload.instance, stable_slot_id: entry.payload.instance, plugin_id: { backend: "built_in", id: entry.payload.plugin_id.replace("builtin:", "") }, enabled: true, params: {}, state_ref: null, latency_samples: 0 });
            }
          }
        }
        next.revision++;
        state = next;
        // Deliberately opaque: the frontend must use query_state, not a guessed result shape.
        return { integration_fixture: true };
      }
      return original(command, args);
    };
  }, initial);
  await page.goto("/");
  await expect(page.locator(".track-header")).toHaveCount(5);
  await expect(page.locator('.error[role="alert"]')).toHaveCount(0);
}
// Control-click is a native context-menu gesture on macOS. Playwright's primary
// modifier uses the host OS, even when Desktop Chrome emulates a Windows UA.
const header = (page: Page, name: string) => page.locator(`.track-header[aria-label^="${name}, "]`);
const selectHeader = (page: Page, name: string, modifiers: Array<"Shift" | "ControlOrMeta"> = []) => header(page, name).locator("strong").click({ modifiers });
const calls = (page: Page) => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_calls")) as Promise<Array<{ command: string; args: { batch?: Batch; trackIds?: string[]; baseRevision: number } }>>;

test("ranges follow each visible surface, controls preserve selection, bulk toggles use one value and batch", async ({ page }) => {
  await setup(page);
  await selectHeader(page, "Return");
  await selectHeader(page, "B", ["Shift"]);
  await expect(page.locator(".track-header.selected")).toHaveCount(4);
  await expect(header(page, "C")).not.toHaveClass(/selected/);
  await page.locator(".bottom-dock").getByRole("tab", { name: "Mixer", exact: true }).click();
  const strip = (name: string) => page.locator(".channel-strip").filter({ has: page.locator(".strip-name", { hasText: new RegExp(`^${name}$`) }) });
  await strip("A").locator(".strip-name").click();
  await strip("C").locator(".strip-name").click({ modifiers: ["Shift"] });
  await expect(page.locator(".channel-strip.selected")).toHaveCount(3);
  await expect(strip("Return")).not.toHaveClass(/selected/);
  await expect(strip("Master")).not.toHaveClass(/selected/);
  await strip("C").locator(".strip-name").click({ modifiers: ["ControlOrMeta"] });
  await expect(page.locator(".channel-strip.selected")).toHaveCount(2);
  await expect(strip("C")).toHaveAttribute("aria-current", "true");
  await expect(strip("C")).not.toHaveClass(/selected/);
  await expect(strip("A")).toHaveClass(/selected/);
  await expect(strip("B")).toHaveClass(/selected/);
  await header(page, "B").getByRole("button", { name: "B, Mute", exact: true }).click();
  const edits = await calls(page);
  expect(edits).toHaveLength(1);
  expect(edits[0].args.batch?.commands).toEqual(["A", "B"].map(track => ({ kind: "set_track_param", payload: { track, value: { type: "mute", value: false } } })));
  await expect(page.locator(".channel-strip.selected")).toHaveCount(2);
  await strip("C").getByRole("button", { name: "C, Solo", exact: true }).click();
  expect((await calls(page))[1].args.batch?.commands).toEqual([{ kind: "set_track_param", payload: { track: "C", value: { type: "solo", value: true } } }]);
});

test("mixer effect insert is atomic, uses independent IDs, preserves selection and a rejected batch adds nothing", async ({ page }) => {
  await setup(page);
  await selectHeader(page, "B"); await selectHeader(page, "C", ["ControlOrMeta"]);
  await page.locator(".bottom-dock").getByRole("tab", { name: "Mixer", exact: true }).click();
  const b = page.locator(".channel-strip").filter({ has: page.getByRole("button", { name: "B", exact: true }) });
  await b.locator(".inserts-add-btn").click();
  await expect(page.locator(".channel-strip.selected")).toHaveCount(2);
  await expect(page.locator(".plugin-ux-picker input")).toHaveAttribute("title", /^Effects apply to selected compatible tracks/);
  await page.getByRole("dialog", { name: "Effect browser", exact: true }).getByRole("textbox").fill("Chorus");
  await page.getByRole("dialog", { name: "Effect browser", exact: true }).getByRole("button", { name: /^Chorus\b/ }).click();
  await page.locator(".plugin-ux-picker").getByText("Stereo", { exact: true }).click();
  const batch = (await calls(page))[0].args.batch!;
  expect(batch.commands).toHaveLength(2);
  const inserts = batch.commands.filter(c => c.kind === "insert_effect");
  expect(inserts.map(c => c.payload.track)).toEqual(["B", "C"]);
  expect(new Set(inserts.map(c => c.payload.instance)).size).toBe(2);
  await expect(page.locator(".channel-strip.selected")).toHaveCount(2);
  await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_reject_next"));
  await b.locator(".inserts-add-btn").click();
  await page.getByRole("dialog", { name: "Effect browser", exact: true }).getByRole("textbox").fill("Chorus");
  await page.getByRole("dialog", { name: "Effect browser", exact: true }).getByRole("button", { name: /^Chorus\b/ }).click();
  await page.locator(".plugin-ux-picker").getByText("Stereo", { exact: true }).click();
  await expect(page.getByRole("alert").filter({ hasText: "Test atomic refusal" })).toBeVisible();
  expect(await calls(page)).toHaveLength(2);
  await expect(page.locator(".channel-strip .plugin-insert-row")).toHaveCount(2);
});

test("header select-all skips Master, does not steal rename selection and sends one clip-inclusive edit", async ({ page }) => {
  await setup(page);
  await selectHeader(page, "A");
  await page.keyboard.press("ControlOrMeta+a");
  await expect(page.locator(".track-header.selected")).toHaveCount(4);
  await expect(header(page, "Master")).not.toHaveClass(/selected/);
  await header(page, "A").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Duplicate with clips", exact: true }).click();
  await expect.poll(() => calls(page)).toEqual([{ command: "duplicate_tracks", args: {
    trackIds: ["Return", "A", "B", "C"], baseRevision: 0, includeClips: true,
  } }]);
  await header(page, "B").locator("strong").dblclick();
  const rename = header(page, "B").getByRole("textbox", { name: "Track name" });
  await rename.fill("Edit only this name");
  await rename.press("ControlOrMeta+a");
  await page.keyboard.type("B");
  await expect(rename).toHaveValue("B");
  await expect(page.locator(".track-header.selected")).toHaveCount(1);
});

test("duplicate menu and primary shortcut use exact IPC arguments, retain source selection and ignore typing", async ({ page }) => {
  await setup(page);
  await selectHeader(page, "A"); await selectHeader(page, "Master", ["ControlOrMeta"]); await selectHeader(page, "B", ["ControlOrMeta"]);
  await expect(page.locator(".track-header.selected")).toHaveCount(3);
  for (const name of ["A", "Master", "B"]) await expect(header(page, name)).toHaveClass(/selected/);
  await header(page, "B").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Duplicate settings only", exact: true }).click();
  await expect(page.locator(".track-header")).toHaveCount(7);
  expect((await calls(page))[0]).toEqual({ command: "duplicate_tracks", args: { trackIds: ["A", "B"], baseRevision: 0 } });
  await expect(page.locator(".track-header.selected")).toHaveCount(3);
  await expect(header(page, "B")).toHaveAttribute("aria-current", "true");
  await header(page, "B").locator("strong").dblclick();
  const rename = header(page, "B").getByRole("textbox", { name: "Track name", exact: true });
  await expect(rename).toBeVisible();
  await rename.fill("Typing");
  await rename.press("ControlOrMeta+d");
  expect(await calls(page)).toHaveLength(1);
  await rename.press("Escape");
  await header(page, "B").focus();
  await page.keyboard.press("ControlOrMeta+d");
  await expect.poll(async () => (await calls(page)).length).toBe(2);
  expect((await calls(page))[1]).toEqual({ command: "duplicate_tracks", args: { trackIds: ["B"], baseRevision: 1 } });
  await expect(page.locator(".track-header")).toHaveCount(8);
  // The second duplicate of B must not re-use the first copy's track ID.
  const state = await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("query_state")) as DesktopState;
  expect(new Set(state.tracks.map(track => track.track_id)).size).toBe(8);
});

test("native text selection is scoped, controls cannot drag a track, and deletion/project switch prune selection", async ({ page }) => {
  await setup(page);
  await selectHeader(page, "B"); await selectHeader(page, "C", ["ControlOrMeta"]);
  await expect(header(page, "B")).toHaveAttribute("draggable", "false");
  await expect(header(page, "B").locator(".track-reorder-handle")).toHaveCount(0);
  expect(await header(page, "B").evaluate(el => getComputedStyle(el).userSelect)).toBe("none");
  await header(page, "B").locator("strong").dblclick();
  const input = header(page, "B").getByRole("textbox", { name: "Track name", exact: true });
  expect(await input.evaluate(el => getComputedStyle(el).userSelect)).toBe("text");
  await input.focus();
  await input.press("ControlOrMeta+a");
  expect(await input.evaluate(el => el instanceof HTMLInputElement ? (el.selectionEnd ?? 0) - (el.selectionStart ?? 0) : -1)).toBe(1);
  await input.press("Escape");
  await selectHeader(page, "C", ["ControlOrMeta"]);
  await page.evaluate(async () => { await window.__TAURI_INTERNALS__!.invoke("test_delete_track", { id: "C" }); window.dispatchEvent(new Event("focus")); });
  await expect(page.locator(".track-header")).toHaveCount(4);
  await expect(header(page, "B")).toHaveClass(/selected/);
  await page.evaluate(async () => { await window.__TAURI_INTERNALS__!.invoke("test_change_project"); window.dispatchEvent(new Event("focus")); });
  await expect(page.locator(".track-header.selected")).toHaveCount(0);
  await page.screenshot({ path: "../../tmp/daw-track/browser-selection.png" });
});
