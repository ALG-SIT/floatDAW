import { expect, test, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

type Call = { command: string; args: Record<string, unknown> };

test.use({ deviceScaleFactor: 2 });

/**
 * Wraps the fixture backend so the test can see import calls, answer them, and emit the
 * Tauri events (import progress, OS file drags) the real backend would send.
 */
async function installImportBackend(page: Page, inspect: unknown[], anchorAfterTempo = 0) {
  await installTauriFixture(page);
  await page.addInitScript(({ inspect, anchorAfterTempo }) => {
    const internals = window.__TAURI_INTERNALS__!;
    // The drag-drop API addresses the current webview by label.
    (internals as unknown as { metadata: unknown }).metadata = {
      currentWindow: { label: "main" },
      currentWebview: { label: "main", windowLabel: "main" },
    };
    const invoke = internals.invoke;
    const transform = internals.transformCallback;
    const callbacks = new Map<number, (message: unknown) => void>();
    const listeners = new Map<string, number[]>();
    const calls: Call[] = [];
    (window as unknown as { __importCalls: Call[] }).__importCalls = calls;
    const emit = (event: string, payload: unknown) => {
      for (const id of listeners.get(event) ?? []) callbacks.get(id)?.({ event, id, payload });
    };
    (window as unknown as { __emit: typeof emit }).__emit = emit;
    internals.transformCallback = (callback, once) => {
      const id = transform(callback, once);
      callbacks.set(id, callback as (message: unknown) => void);
      return id;
    };
    internals.invoke = async (command, args = {}) => {
      if (command === "plugin:event|listen") {
        const event = String(args.event);
        listeners.set(event, [...(listeners.get(event) ?? []), Number(args.handler)]);
      }
      if (command === "plugin:event|unlisten") {
        const event = String(args.event);
        listeners.set(event, (listeners.get(event) ?? []).filter((id) => id !== Number(args.eventId)));
      }
      if (["pick_import_files", "inspect_import_files", "apply_import_tempo", "import_midi_file", "import_media_new_track", "import_media_to_track"].includes(command)) {
        calls.push({ command, args: structuredClone(args) });
      }
      if (command === "pick_import_files") return (inspect as Array<{ path: string }>).map((file) => file.path);
      if (command === "inspect_import_files") return inspect;
      if (command === "apply_import_tempo") return { commit: {}, anchor_sample: anchorAfterTempo };
      if (command === "import_midi_file") return {};
      if (command === "import_media_new_track" || command === "import_media_to_track") {
        const jobId = args.jobId;
        setTimeout(() => emit("float://import-progress", { job_id: jobId, file_name: "", stage: "done", progress: 1, error: null }), 10);
        return jobId;
      }
      return invoke(command, args);
    };
  }, { inspect, anchorAfterTempo });
}

const importCalls = (page: Page) => page.evaluate(() => (window as unknown as { __importCalls: Call[] }).__importCalls);

test("a declared tempo is offered once and adopted before the files land on the dropped bar", async ({ page }, testInfo) => {
  await installImportBackend(page, [
    { path: "/tmp/Loop 128bpm.wav", file_name: "Loop 128bpm.wav", kind: "audio", midi_parts: [], error: null,
      tempo: { bpm: 128, numerator: null, denominator: null, later_tempo_changes: 0, later_meter_changes: 0, source: "file_name", matches_project: false } },
    { path: "/tmp/song.mid", file_name: "song.mid", kind: "midi", error: null,
      midi_parts: [{ name: "Piano", note_count: 12, percussion: false }, { name: "Drums", note_count: 30, percussion: true }],
      tempo: { bpm: 90, numerator: 3, denominator: 4, later_tempo_changes: 1, later_meter_changes: 0, source: "midi_file", matches_project: false } },
    { path: "/tmp/notes.txt", file_name: "notes.txt", kind: "unsupported", midi_parts: [], error: null, tempo: null },
  ], 4_800);
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await page.getByTestId("empty-timeline-import").click();

  const dialog = page.getByRole("dialog", { name: "Use the file's tempo?" });
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("128 BPM");
  await expect(dialog).toContainText("90 BPM · 3/4");
  await expect(dialog).toContainText("song.mid · MIDI tempo map · later changes: 1");
  await page.screenshot({ path: testInfo.outputPath("tempo-dialog.png") });
  await dialog.getByRole("radio").nth(1).check();
  await dialog.getByRole("button", { name: "Use this tempo" }).click();
  await expect(dialog).toHaveCount(0);

  await expect.poll(async () => (await importCalls(page)).map((call) => call.command)).toEqual([
    "pick_import_files", "inspect_import_files", "apply_import_tempo", "import_media_new_track", "import_midi_file",
  ]);
  const calls = await importCalls(page);
  expect(calls[2].args).toEqual({ path: "/tmp/song.mid", anchorSample: 0 });
  // Both files start where the adopted tempo put the original bar.
  expect(calls[3].args.startSample).toBe(4_800);
  expect(calls[4].args).toEqual({ path: "/tmp/song.mid", trackId: null, startSample: 4_800 });
  await expect(page.locator(".session-notices [role=alert]")).toContainText("notes.txt: This file type cannot be imported");
});

test("keeping the project tempo imports without a tempo change, and cancel imports nothing", async ({ page }) => {
  await installImportBackend(page, [
    { path: "/tmp/Loop 128bpm.wav", file_name: "Loop 128bpm.wav", kind: "audio", midi_parts: [], error: null,
      tempo: { bpm: 128, numerator: null, denominator: null, later_tempo_changes: 0, later_meter_changes: 0, source: "file_name", matches_project: false } },
  ]);
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();

  await page.getByTestId("empty-timeline-import").click();
  await page.getByRole("dialog").getByRole("button", { name: "Cancel import" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect((await importCalls(page)).map((call) => call.command)).toEqual(["pick_import_files", "inspect_import_files"]);

  await page.getByTestId("empty-timeline-import").click();
  await page.getByRole("dialog").getByRole("button", { name: "Keep project tempo" }).click();
  await expect.poll(async () => (await importCalls(page)).map((call) => call.command).slice(2)).toEqual([
    "pick_import_files", "inspect_import_files", "import_media_new_track",
  ]);
});

test("dropping several files from the OS shows the stem hint and imports each on its own track", async ({ page }, testInfo) => {
  await installImportBackend(page, [
    { path: "/tmp/kick.wav", file_name: "kick.wav", kind: "audio", midi_parts: [], error: null, tempo: null },
    { path: "/tmp/snare.wav", file_name: "snare.wav", kind: "audio", midi_parts: [], error: null, tempo: null },
  ]);
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const importButton = page.getByTestId("empty-timeline-import");
  await expect(importButton).toBeVisible();
  const position = await importButton.evaluate((button, mac) => {
    const rect = button.getBoundingClientRect();
    const x = rect.x + rect.width / 2;
    const y = rect.y + rect.height / 2;
    if (!button.contains(document.elementFromPoint(x, y))) throw new Error("Empty-project import action is not at the drag point");
    // Wry sends view points on macOS and physical client pixels on Windows.
    const scale = mac ? 1 : window.devicePixelRatio || 1;
    return { x: x * scale, y: y * scale };
  }, process.platform === "darwin");
  const paths = ["/tmp/kick.wav", "/tmp/snare.wav"];
  const emit = (event: string, payload: unknown) => page.evaluate(([event, payload]) =>
    (window as unknown as { __emit: (event: string, payload: unknown) => void }).__emit(event as string, payload), [event, payload] as const);

  await emit("tauri://drag-enter", { paths, position });
  await emit("tauri://drag-over", { position });
  const hint = page.locator(".timeline-drop-target");
  await expect(hint).toBeInViewport();
  await expect(hint).toContainText("Import 2 files as new tracks");
  await expect(hint).toContainText("kick.wav");
  await page.screenshot({ path: testInfo.outputPath("drop-hint.png") });
  await emit("tauri://drag-drop", { paths, position });
  await expect(page.locator(".timeline-drop-target")).toHaveCount(0);

  await expect.poll(async () => (await importCalls(page)).filter((call) => call.command === "import_media_new_track").length).toBe(2);
  const imports = (await importCalls(page)).filter((call) => call.command === "import_media_new_track");
  expect(imports.map((call) => call.args.path)).toEqual(paths);
  expect(imports[0].args.startSample).toBeGreaterThan(0); // Not the empty project's playhead.
  expect(imports[0].args.startSample).toBe(imports[1].args.startSample);
});
