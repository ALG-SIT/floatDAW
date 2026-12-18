import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { runNativeMenuCommand } from "./workspaceHelpers";
import type { DesktopState, TrackDetail } from "../src/types";

test.use({ viewport: { width: 1280, height: 800 }, launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });
const track = (id: string): TrackDetail => ({
  track_id: id, kind: "audio", name: id, gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: [],
});
const externalEffect = (id: string, enabled = true): TrackDetail["effects"][number] => ({
  id,
  stable_slot_id: `slot-${id}`,
  plugin_id: { backend: "vst3", id: "private-plugin-identifier" },
  params: {},
  state_ref: null,
  latency_samples: 0,
  enabled,
});

const buttonContrast = (element: Element) => {
    const style = getComputedStyle(element);
    const luminance = (color: string) => {
      const channels = color.match(/[\d.]+/g)?.slice(0, 3).map(Number);
      if (!channels || channels.length !== 3) throw new Error(`Unsupported color ${color}`);
      const [r, g, b] = channels.map(value => {
        const c = value / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const foreground = luminance(style.color);
    const background = luminance(style.backgroundColor);
    return (Math.max(foreground, background) + 0.05) / (Math.min(foreground, background) + 0.05);
  };

test("background plugin capture disables playback and recording until completion", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice")], recording: {
    recording: false, armed_track: "Voice", input_source: null, input_level: 0,
    received_note: null, preview_frames: 0, dropped_samples: 0, count_in_bars: 0,
  } });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const originalInvoke = internals.invoke;
    const originalTransform = internals.transformCallback;
    const callbacks = new Map<number, (message: unknown) => void>();
    let eventHandler: number | undefined;
    let starts = 0;
    // The fixture backend owns the capture flag, so resyncs report it like the real backend.
    let captureActive = false;
    internals.transformCallback = callback => {
      const id = originalTransform(callback);
      callbacks.set(id, callback);
      return id;
    };
    internals.invoke = async (command, args) => {
      if (command === "plugin:event|listen" && args?.event === "float://event" && typeof args.handler === "number") eventHandler = args.handler;
      if (command === "query_state") {
        const state = await originalInvoke(command, args);
        if (typeof state !== "object" || state === null || !("transport" in state)) return state;
        const transport = state.transport;
        if (typeof transport !== "object" || transport === null) return state;
        return { ...state, transport: { ...transport, plugin_state_capture_active: captureActive } };
      }
      if (command === "test_capture") {
        captureActive = args?.active === true;
        // emit: false models a completion event that never reaches the frontend.
        if (args?.emit === false) return null;
        const state = await originalInvoke("query_state");
        if (typeof state !== "object" || state === null || !("transport" in state)) throw new Error("Missing transport fixture");
        const transport = state.transport;
        if (typeof transport !== "object" || transport === null) throw new Error("Invalid transport fixture");
        if (eventHandler === undefined) throw new Error("Missing event subscription");
        callbacks.get(eventHandler)?.({ event: "float://event", id: 1, payload: {
          type: "transport", transport: { ...transport, plugin_state_capture_active: captureActive },
        } });
        return null;
      }
      if (command === "transport_toggle" || command === "transport_control" || command === "start_recording") starts++;
      if (command === "test_starts") return starts;
      return originalInvoke(command, args);
    };
  });
  await page.goto("/");
  const play = page.getByRole("button", { name: "Play", exact: true });
  const record = page.getByRole("button", { name: "Record", exact: true });
  await expect(play).toBeEnabled();
  await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_capture", { active: true }));
  await expect(play).toBeDisabled();
  await expect(record).toBeDisabled();
  // A resync during the capture (focus, or the heartbeat after a >2 s frame
  // stall on a loaded runner) must keep reporting the backend's capture.
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await page.waitForTimeout(500);
  await expect(play).toBeDisabled();
  await expect(play).toHaveAttribute("aria-describedby", "transport-capture-status");
  await expect(page.locator('.status-save [role="status"]')).toHaveText("Saving…");
  await page.locator("h1").click();
  await page.keyboard.press("Space");
  await page.keyboard.press("r");
  expect(await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_starts"))).toBe(0);
  await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_capture", { active: false }));
  await expect(play).toBeEnabled();
  await expect(record).toBeEnabled();
  await page.keyboard.press("Space");
  await expect.poll(() => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_starts"))).toBe(1);
  // Simulate a lost completion event: the backend finishes the capture without
  // the event reaching the frontend, and focus recovery fetches the backend's
  // stopped/capture-free transport at the same project revision.
  await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_capture", { active: true }));
  await expect(play).toBeDisabled();
  await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_capture", { active: false, emit: false }));
  await page.waitForTimeout(500);
  await expect(play).toBeDisabled();
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(play).toBeEnabled();
});

test("hovered Play and audio Apply retain readable contrast", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice")] });
  await page.goto("/");
  const play = page.getByRole("button", { name: "Play", exact: true });
  await play.hover();
  expect(await play.evaluate(buttonContrast)).toBeGreaterThanOrEqual(4.5);
  await runNativeMenuCommand(page, "view.settings");
  await page.getByRole("tab", { name: "Audio", exact: true }).click();
  const apply = page.getByRole("button", { name: "Apply Audio Settings", exact: true });
  await apply.hover();
  const contrast = await apply.evaluate(buttonContrast);
  expect(contrast).toBeGreaterThanOrEqual(4.5);
});

test("recording and input controls fit inside the compact track header", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice")] });
  await page.goto("/");
  const header = page.locator(".track-header");
  await expect(header).toBeVisible();
  const box = await header.boundingBox();
  for (const control of await header.locator(".track-header-controls > button, .track-input-select").all()) {
    const bounds = await control.boundingBox();
    expect(bounds!.x).toBeGreaterThanOrEqual(box!.x);
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(box!.x + box!.width - 1);
    const fullyHit = await control.evaluate(el => {
      const r = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(r.right - 1, r.top + r.height / 2));
    });
    expect(fullyHit).toBe(true);
  }
});

test("dropping a track header reorders the dragged track through CommandBus", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice"), track("Bass")] });
  // Keep both headers in the visible timeline while performing the pointer drag.
  await page.addInitScript(() => localStorage.setItem("float-bottom-height", "280"));
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let moved: unknown = null;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "apply_batch") moved = args?.batch;
      if (command === "test_reorder_batch") return moved;
      return original(command, args);
    };
  });
  await page.goto("/");
  const headers = page.locator(".track-header");
  await expect(headers).toHaveCount(2);
  // Reorder is a pointer gesture on the header, not native HTML drag-and-drop.
  const from = (await headers.nth(0).locator(".track-header-title strong").boundingBox())!;
  const to = (await headers.nth(1).boundingBox())!;
  const x = from.x + from.width / 2;
  await page.mouse.move(x, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(x, to.y + to.height / 2, { steps: 12 });
  await page.mouse.up();
  await expect.poll(() => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_reorder_batch"))).toMatchObject({
    commands: [{ kind: "reorder_track", payload: { track: "Voice", to_index: 1 } }],
  });
});

test("Gain and Pan automation choices create native CommandBus targets", async ({ page }) => {
  await installTauriFixture(page, { tracks: [{ ...track("track-voice"), name: "Voice" }] });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    const batches: unknown[] = [];
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "apply_batch") batches.push(args?.batch);
      if (command === "test_automation_batches") return batches;
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Voice, Toggle Automation Lane" }).click();
  const openParameterPicker = async () => page.getByRole("button", { name: "Select Parameter...", exact: true }).click();
  const select = page.getByRole("dialog", { name: "Select Parameter..." }).getByRole("combobox", { name: "Select Parameter..." });
  await openParameterPicker();
  await select.selectOption("native:fader");
  await openParameterPicker();
  await select.selectOption("native:pan");
  await expect.poll(async () => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_automation_batches"))).toMatchObject([
    { commands: [{ kind: "add_automation_point", payload: { target: "track:track-voice:fader", value: 0 } }] },
    { commands: [{ kind: "add_automation_point", payload: { target: "track:track-voice:pan", value: 0 } }] },
  ]);
});

test("saving refreshes Saved at the same revision without refetching drafts", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice")], has_unsaved_changes: true, revision: 4 });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let saving = false;
    let draftQueriesDuringSave = 0;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "save_project") saving = true;
      if (saving && command === "list_drafts") draftQueriesDuringSave++;
      if (command === "test_save_draft_queries") return draftQueriesDuringSave;
      return original(command, args);
    };
  });
  await page.goto("/");
  await expect(page.locator('.status-save [role="status"]')).toHaveText("Unsaved");
  await runNativeMenuCommand(page, "project.save");
  await expect(page.locator('.status-save [role="status"]')).toHaveText("Saved");
  expect(await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_save_draft_queries"))).toBe(0);
});

test("same-revision capture status keeps the newest warning and preserves manual dirty state", async ({ page }) => {
  await installTauriFixture(page, {
    tracks: [track("Voice")],
    revision: 17,
    has_unsaved_changes: true,
    save_status_sequence: 1,
    plugin_state_capture_deferred: false,
    plugin_state_capture_incomplete: false,
  });
  await page.addInitScript(() => {
    type SaveStatus = Pick<DesktopState,
      "revision" | "save_status_sequence" | "has_unsaved_changes"
      | "plugin_state_capture_deferred" | "plugin_state_capture_incomplete">;
    const isRecord = (value: unknown): value is Record<string, unknown> =>
      typeof value === "object" && value !== null && !Array.isArray(value);
    const parseSaveStatus = (value: unknown): SaveStatus => {
      if (!isRecord(value)
        || typeof value.revision !== "number"
        || typeof value.save_status_sequence !== "number"
        || typeof value.has_unsaved_changes !== "boolean"
        || typeof value.plugin_state_capture_deferred !== "boolean"
        || typeof value.plugin_state_capture_incomplete !== "boolean") {
        throw new Error("Invalid save status fixture");
      }
      return {
        revision: value.revision,
        save_status_sequence: value.save_status_sequence,
        has_unsaved_changes: value.has_unsaved_changes,
        plugin_state_capture_deferred: value.plugin_state_capture_deferred,
        plugin_state_capture_incomplete: value.plugin_state_capture_incomplete,
      };
    };

    const internals = window.__TAURI_INTERNALS__!;
    const originalInvoke = internals.invoke;
    const originalTransform = internals.transformCallback;
    const callbacks = new Map<number, (message: unknown) => void>();
    let eventHandler: number | undefined;
    let queryCount = 0;
    let queryStatus: SaveStatus = {
      revision: 17,
      save_status_sequence: 1,
      has_unsaved_changes: true,
      plugin_state_capture_deferred: false,
      plugin_state_capture_incomplete: false,
    };
    internals.transformCallback = callback => {
      const id = originalTransform(callback);
      callbacks.set(id, callback);
      return id;
    };
    internals.invoke = async (command, args) => {
      if (command === "plugin:event|listen" && args?.event === "float://event" && typeof args.handler === "number") {
        eventHandler = args.handler;
      }
      if (command === "query_state") {
        queryCount++;
        const project = await originalInvoke(command, args);
        if (!isRecord(project)) throw new Error("Missing query_state fixture");
        return { ...project, ...queryStatus };
      }
      if (command === "test_save_status_query_count") return queryCount;
      if (command === "test_set_save_status_query") {
        queryStatus = parseSaveStatus(args?.status);
        return null;
      }
      if (command === "test_emit_save_status") {
        if (eventHandler === undefined) throw new Error("Missing save_status event subscription");
        callbacks.get(eventHandler)?.({
          event: "float://event",
          id: 1,
          payload: { type: "save_status", status: parseSaveStatus(args?.status) },
        });
        return null;
      }
      return originalInvoke(command, args);
    };
  });
  await page.goto("/");

  const status = page.locator('.status-save [role="status"]');
  const play = page.getByRole("button", { name: "Play", exact: true });
  await expect(status).toHaveText("Unsaved");
  const queriesBeforeFailure = Number(await page.evaluate(() =>
    window.__TAURI_INTERNALS__!.invoke("test_save_status_query_count")));
  await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_emit_save_status", { status: {
    revision: 17,
    save_status_sequence: 2,
    has_unsaved_changes: true,
    plugin_state_capture_deferred: false,
    plugin_state_capture_incomplete: true,
  } }));
  await expect(status).toHaveText("Plug-in save incomplete");
  await expect(play).toBeEnabled();
  await expect.poll(async () => Number(await page.evaluate(() =>
    window.__TAURI_INTERNALS__!.invoke("test_save_status_query_count")))).toBeGreaterThan(queriesBeforeFailure);
  // The same-revision query_state response is sequence 1 and must not erase sequence 2.
  await expect(status).toHaveText("Plug-in save incomplete");

  const queriesBeforeSuccess = Number(await page.evaluate(() =>
    window.__TAURI_INTERNALS__!.invoke("test_save_status_query_count")));
  await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_set_save_status_query", { status: {
    revision: 17,
    save_status_sequence: 3,
    has_unsaved_changes: true,
    plugin_state_capture_deferred: false,
    plugin_state_capture_incomplete: false,
  } }));
  await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_emit_save_status", { status: {
    revision: 17,
    save_status_sequence: 3,
    has_unsaved_changes: true,
    plugin_state_capture_deferred: false,
    plugin_state_capture_incomplete: false,
  } }));
  await expect(status).toHaveText("Unsaved");
  await expect.poll(async () => Number(await page.evaluate(() =>
    window.__TAURI_INTERNALS__!.invoke("test_save_status_query_count")))).toBeGreaterThan(queriesBeforeSuccess);
  // Successful capture clears its warning, while the unsaved manual revision remains dirty.
  await expect(status).toHaveText("Unsaved");
  await expect(play).toBeEnabled();
});

test("a deferred vendor state capture remains visible after saving", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice")], has_unsaved_changes: true, plugin_state_capture_deferred: true });
  await page.goto("/");
  await expect(page.locator('.status-save [role="status"]')).toHaveText("Plug-in save pending");
  await expect(page.locator('.status-save [role="status"]')).toHaveAttribute("title", "Stop and save to capture plug-in state");
  await runNativeMenuCommand(page, "project.save");
  // 保存後は「曲は保存済み」と「プラグイン設定は停止後」の二段に分かれる。
  await expect(page.locator('.status-save [role="status"]')).toHaveText("Song saved");
  await expect(page.locator(".status-save-deferred")).toHaveText("Plug-in settings save after stop");
  await expect(page.locator(".status-save-deferred")).toHaveAttribute("title", "Stop and save to capture plug-in state");
  await expect(page.getByRole("button", { name: "Stop", exact: true })).toBeVisible();
});

test("an edit committed between save and refresh keeps the song unsaved", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice")], has_unsaved_changes: true, plugin_state_capture_deferred: true });
  // 保存の直後、状態を取り直す前に外部エージェントの編集が確定したことにする。
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let saved = false;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      const value = await original(command, args);
      if (command === "save_project") saved = true;
      if (command === "query_state" && saved) {
        const state = value as { revision: number; has_unsaved_changes: boolean };
        return { ...state, revision: state.revision + 1, has_unsaved_changes: true };
      }
      return value;
    };
  });
  await page.goto("/");
  await runNativeMenuCommand(page, "project.save");
  await expect(page.locator('.status-save [role="status"]')).toHaveText("Plug-in save pending");
  await expect(page.locator(".status-save-deferred")).toHaveCount(0);
});

test("mixer gain controls align despite different insert counts", async ({ page }) => {
  const voice = track("Voice");
  voice.effects = [0, 1, 2].map(index => ({ id: `effect-${index}`, stable_slot_id: `effect-${index}`,
    plugin_id: { backend: "built_in", id: "float.chorus" }, enabled: true, params: {}, state_ref: null, latency_samples: 0 }));
  await installTauriFixture(page, { tracks: [voice, track("Bass")] });
  await page.goto("/");
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  const faders = page.locator(".channel-fader");
  await expect(faders).toHaveCount(2);
  const a = await faders.nth(0).boundingBox();
  const b = await faders.nth(1).boundingBox();
  expect(Math.abs(a!.y - b!.y)).toBeLessThan(1);
});

test("a track armed in backend state exposes the disarm action and pressed state", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice")], recording: {
    recording: false, armed_track: "Voice", input_source: null, input_level: 0,
    received_note: null, preview_frames: 0, dropped_samples: 0, count_in_bars: 0,
  } });
  await page.goto("/");
  const disarm = page.getByRole("button", { name: "Disarm Voice", exact: true });
  await expect(disarm).toHaveCount(2);
  for (const control of await disarm.all()) await expect(control).toHaveAttribute("aria-pressed", "true");
});

test("unavailable audio identifies the problem and opens settings", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice")], backend: {
    state: "transport_only", detail: "Audio output unavailable: unsupported buffer", events: [],
    sr_mode: { is_resampled: false, device_sr: 0, project_sr: 48_000 },
  } });
  await page.goto("/");
  const status = page.getByRole("button", { name: "Audio unavailable", exact: true });
  await expect(status).toHaveAttribute("title", "Audio output unavailable: unsupported buffer");
  await status.click();
  await expect(page.getByRole("dialog", { name: "Settings", exact: true })).toBeVisible();
});


test("numeric gain entry replaces the previous value without select-all", async ({ page }) => {
  const voice = track("Voice"); voice.gain_db = -4;
  await installTauriFixture(page, { tracks: [voice] });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let committed: unknown = null;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "apply_batch") committed = args?.batch;
      if (command === "test_numeric_batch") return committed;
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("slider", { name: "Voice, Gain", exact: true }).dblclick();
  const entry = page.locator(".knob-value-input");
  await expect(entry).toBeFocused();
  await entry.pressSequentially("-3.5");
  await expect(entry).toHaveValue("-3.5");
  await entry.press("Enter");
  await expect.poll(() => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_numeric_batch"))).toMatchObject({
    commands: [{ kind: "set_track_param", payload: { track: "Voice", value: { type: "volume", value: -3.5 } } }],
  });
});


test("Tab from an in-place value entry commits and moves on instead of refocusing the control", async ({ page }) => {
  const voice = track("Voice");
  await installTauriFixture(page, { tracks: [voice] });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let committed: unknown = null;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "apply_batch") committed = args?.batch;
      if (command === "test_tab_batch") return committed;
      return original(command, args);
    };
  });
  await page.goto("/");
  const pan = page.getByRole("slider", { name: "Voice, Pan", exact: true });
  await pan.dblclick();
  const entry = page.locator(".knob-value-input");
  await expect(entry).toBeFocused();
  await entry.fill("L20");
  await entry.press("Tab");
  await expect.poll(() => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_tab_batch"))).toMatchObject({
    commands: [{ kind: "set_track_param", payload: { track: "Voice", value: { type: "pan", value: -0.2 } } }],
  });
  await expect(entry).toHaveCount(0);
  await expect(pan).not.toBeFocused();
});

test("Undo remains available while a track gain slider is focused", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("Voice")], can_undo: true });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let undos = 0;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "undo") undos++;
      if (command === "test_slider_undos") return undos;
      return original(command, args);
    };
  });
  await page.goto("/");
  const slider = page.getByRole("slider", { name: "Voice, Gain", exact: true });
  await slider.focus();
  await slider.press("ControlOrMeta+z");
  await expect.poll(() => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_slider_undos"))).toBe(1);
});

test("a header fader drags horizontally and keeps its value when switching between coarse and fine travel", async ({ page }) => {
  const voice = track("Voice"); voice.gain_db = -12;
  await installTauriFixture(page, { tracks: [voice] });
  await page.goto("/");
  const slider = page.getByRole("slider", { name: "Voice, Gain", exact: true });
  const bounds = (await slider.boundingBox())!;
  // The whole drawn fader is the hit area (not a 25px square at its left edge).
  const drawn = (await slider.locator("..").boundingBox())!;
  expect(bounds.width).toBeCloseTo(drawn.width, 0);
  const x = bounds.x + bounds.width / 2, y = bounds.y + bounds.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y - 30); // vertical travel does not move a horizontal fader
  await expect(slider).toHaveValue("-12");
  await page.mouse.move(x + 20, y - 30);
  const coarse = Number(await slider.inputValue());
  expect(coarse).toBeGreaterThan(-12);
  await page.keyboard.down("Shift");
  await page.mouse.move(x + 20, y - 31);
  await expect(slider).toHaveValue(String(coarse));
  await page.mouse.move(x + 22, y - 31);
  const fine = Number(await slider.inputValue());
  expect(fine - coarse).toBeGreaterThan(0);
  expect(fine - coarse).toBeLessThan(.5);
  await page.keyboard.up("Shift");
  await page.mouse.up();
});

test("a dial drag keeps its value when switching between coarse and fine travel", async ({ page }) => {
  const voice = track("Voice");
  await installTauriFixture(page, { tracks: [voice] });
  await page.goto("/");
  const slider = page.getByRole("slider", { name: "Voice, Pan", exact: true });
  const bounds = await slider.boundingBox();
  expect(await slider.evaluate(element => {
    const rect = element.getBoundingClientRect();
    return element.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
  })).toBe(true);
  const x = bounds!.x + bounds!.width / 2;
  const y = bounds!.y + bounds!.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y - 20);
  const coarse = Number(await slider.inputValue());
  expect(coarse).toBeGreaterThan(0);
  await page.keyboard.down("Shift");
  await page.mouse.move(x + 1, y - 20);
  await expect(slider).toHaveValue(String(coarse));
  await page.mouse.move(x + 1, y - 30);
  const fine = Number(await slider.inputValue());
  expect(fine - coarse).toBeGreaterThan(0);
  expect(fine - coarse).toBeLessThan(.5);
  await page.keyboard.up("Shift");
  await page.mouse.move(x + 2, y - 30);
  await expect(slider).toHaveValue(String(fine));
  await page.mouse.up();
});

test("footer opens retryable plug-ins at their Mixer insert slots", async ({ page }) => {
  const voice = {
    ...track("voice-track"),
    name: "Voice",
    effects: [
      ...Array.from({ length: 7 }, (_, index) => externalEffect(`voice-healthy-${index + 1}`)),
      externalEffect("voice-instance"),
    ],
    plugin_health: [{ instance_id: "voice-instance", status: "crashed" as const, reason: "/private/helper/path" }],
  };
  const bass = {
    ...track("bass-track"),
    name: "Bass",
    effects: [externalEffect("bass-instance")],
    plugin_health: [{ instance_id: "bass-instance", status: "unavailable" as const, reason: "private failure detail" }],
  };
  const muted = {
    ...track("muted-track"),
    name: "Muted",
    effects: [externalEffect("muted-instance", false)],
    plugin_health: [{ instance_id: "muted-instance", status: "crashed" as const }],
  };
  const unhealthyBypass = {
    ...track("stalled-track"),
    name: "Stalled",
    effects: [externalEffect("stalled-instance")],
    plugin_health: [{ instance_id: "stalled-instance", status: "bypassed_unhealthy" as const }],
  };
  await installTauriFixture(page, { tracks: [voice, bass, muted, unhealthyBypass] });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const originalInvoke = internals.invoke;
    const scrollCalls: string[] = [];
    const nativeScrollIntoView = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = function (options?: boolean | ScrollIntoViewOptions) {
      scrollCalls.push(typeof this.className === "string" ? this.className : this.tagName);
      nativeScrollIntoView?.call(this, options);
    };
    let retryArgs: unknown = null;
    internals.invoke = async (command, args) => {
      if (command === "reinstantiate_plugins") {
        retryArgs = args;
        return null;
      }
      if (command === "test_retry_args") return retryArgs;
      if (command === "test_scroll_calls") return scrollCalls;
      if (command === "test_clear_scroll_calls") { scrollCalls.length = 0; return null; }
      return originalInvoke(command, args);
    };
  });
  await page.goto("/");

  const attention = page.locator(".plugin-health-attention");
  await expect(attention.locator("summary")).toHaveText("Plug-ins need attention: 3");
  await attention.locator("summary").click();
  await expect(attention.getByRole("button")).toHaveCount(3);
  await expect(attention).not.toContainText("private-plugin-identifier");
  await expect(attention).not.toContainText("/private/helper/path");
  await expect(attention).not.toContainText("private failure detail");

  await attention.getByRole("button", { name: "Open Stalled, insert 1, in Device Chain to retry" }).click();
  const stalledStrip = page.locator(".channel-strip").filter({ has: page.getByRole("button", { name: "Stalled", exact: true }) });
  const stalledSlot = stalledStrip.locator(".insert-slot:not(.empty)");
  await expect(stalledSlot).toHaveClass(/unhealthy/);
  await expect(stalledSlot.getByRole("button", { name: "Retry", exact: true })).toBeVisible();
  await attention.locator("summary").click();
  await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_clear_scroll_calls"));
  await attention.getByRole("button", { name: "Open Voice, insert 8, in Device Chain to retry" }).click();
  await expect(page.getByRole("tab", { name: "Mixer", exact: true })).toHaveAttribute("aria-selected", "true");
  const voiceStrip = page.locator(".channel-strip").filter({ has: page.getByRole("button", { name: "Voice", exact: true }) });
  const targetCard = voiceStrip.locator(".insert-slot:not(.empty)").nth(7);
  const retry = targetCard.getByRole("button", { name: "Retry", exact: true });
  await expect(retry).toBeVisible();
  await expect(retry).toBeFocused();
  await expect(targetCard.locator(".insert-bypass-toggle")).toHaveAttribute("aria-pressed", "true");
  await expect(targetCard.getByRole("button", { name: /^Open in window: / })).toBeVisible();
  await expect(targetCard).toBeInViewport();
  await expect.poll(() => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_scroll_calls")))
    .toContain("track-header selected");
  await retry.click();
  await expect.poll(() => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_retry_args")))
    .toEqual({ instanceId: "voice-instance" });
});

test("Default Input clears an explicit track input before recording is armed", async ({ page }) => {
  await installTauriFixture(page, { tracks: [track("voice-track")], recording: {
    recording: false, armed_track: "voice-track", input_source: "mic-1", input_level: 0,
    received_note: null, preview_frames: 0, dropped_samples: 0, count_in_bars: 0,
  } });
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const invoke = internals.invoke;
    let armArgs: unknown = null;
    internals.invoke = async (command, args) => {
      if (command === "recording_inputs") return [{ id: "mic-1", name: "Studio Mic" }];
      if (command === "arm_recording") { armArgs = args; return null; }
      if (command === "test_arm_args") return armArgs;
      return invoke(command, args);
    };
  });
  await page.goto("/");
  const input = page.locator(".track-input-select");
  await expect(input).toHaveValue("mic-1");
  await input.selectOption("");
  await expect.poll(() => page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_arm_args")))
    .toMatchObject({ track: "voice-track", inputSource: null });
});
