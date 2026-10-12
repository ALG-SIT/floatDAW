import { expect, test } from "@playwright/test";
import type { DesktopState, HistoryEntry, MidiNote } from "../src/types";
import { installTauriFixture } from "./tauriFixture";

function historyEntry(id: number, base: string, next: string, source: "ai" | "ui", actor: "ai" | "user", notes: MidiNote[]): HistoryEntry {
  return {
    history_entry_id: id,
    actor: actor === "ai" ? { type: "ai", session_id: "playwright-session" } : { type: "user" },
    label: "Magic fixture edit",
    timestamp: id,
    diff_summary: { change_count: 1, affected_entities: 1, destructive_effects: 0, operations: ["set"] },
    diff: { changes: [{
      target: { type: "clip", id: "magic-midi-clip" }, operation: "set",
      before: { type: "notes", value: [{ start: 0, len: 240_000, key: 60, velocity: 80 }] },
      after: { type: "notes", value: notes }, quantize_error_samples: null,
    }], impact: { affected_entities: 1, destructive_effects: 0 } },
    source,
    action_id: source === "ai" ? "partner.write_notes" : "command.add_midi_note",
    undo_label: "Undo magic fixture edit",
    undo_group: source === "ai" ? { id: "playwright-run", label: "AI edit" } : null,
    base_snapshot_id: base,
    resulting_snapshot_id: next,
  };
}

const initialNote: MidiNote = { start: 0, len: 240_000, key: 60, velocity: 80 };
const addedNote: MidiNote = { start: 240_000, len: 240_000, key: 64, velocity: 92 };
const followupNote: MidiNote = { start: 480_000, len: 240_000, key: 67, velocity: 90 };
const postRedoNote: MidiNote = { start: 720_000, len: 240_000, key: 69, velocity: 94 };
const reducedNote: MidiNote = { start: 960_000, len: 240_000, key: 65, velocity: 88 };

function initialProject(): Partial<DesktopState> {
  return {
    revision: 1,
    tracks: [{
      track_id: "magic-midi-track", kind: "midi", name: "Magic", gain_db: 0, pan: 0,
      mute: false, solo: false, effects: [], plugin_health: [], automation: [],
      clips: [{
        clip_id: "magic-midi-clip", placement: { type: "musical", start: 0 },
        extent: { type: "musical", len: 3_840_000 },
        content: { type: "midi", value: { notes: [initialNote], local_start: 0, local_len: 3_840_000 } },
        fades: { fade_in: null, fade_out: null }, gain_db: 0,
      }],
    }],
    history: [historyEntry(8, "seed", "snapshot-1", "ai", "ai", [initialNote])],
  };
}

test("animates only new AI MIDI edits, then settles and captures the rendered entrance", async ({ page }, testInfo) => {
  await installTauriFixture(page, initialProject());
  const historySeed = historyEntry(8, "seed", "snapshot-1", "ai", "ai", [initialNote]);
  await page.addInitScript(({ initialNote, addedNote, followupNote, postRedoNote, reducedNote, historySeed }) => {
    const internals = window.__TAURI_INTERNALS__! as unknown as {
      invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>;
      transformCallback: (callback: (message: unknown) => void) => number;
    };
    const callbacks = new Map<number, (message: unknown) => void>();
    const originalTransform = internals.transformCallback.bind(internals);
    const originalInvoke = internals.invoke.bind(internals);
    let project: Record<string, unknown> | null = null;
    let pendingSource: "ai" | "ui" | "mix" | "effect_add" | "effect_params" | "undo" | "redo" | null = null;
    let projectEventCallback: ((message: unknown) => void) | null = null;
    let historyHighWater = 8;
    let aiNoteIndex = 0;
    let redoEntry: HistoryEntry | null = null;
    let redoNotes: MidiNote[] | null = null;

    internals.transformCallback = (callback) => {
      const id = originalTransform(callback);
      callbacks.set(id, callback);
      return id;
    };
    internals.invoke = async (command, args = {}) => {
      if (command === "plugin:event|listen" && args.event === "float://event") {
        projectEventCallback = callbacks.get(Number(args.handler)) ?? null;
        return args.handler;
      }
      if (command === "magic_test_emit_commit") {
        pendingSource = args.source === "ai" || args.source === "mix" || args.source === "effect_add" || args.source === "effect_params" || args.source === "undo" || args.source === "redo"
          ? args.source : "ui";
        const revision = typeof project?.revision === "number" ? project.revision + 1 : 2;
        projectEventCallback?.({ event: "float://event", id: 1, payload: { type: "revision", revision } });
        return null;
      }
      if (command === "query_state") {
        const result = await originalInvoke(command, args) as Record<string, unknown>;
        project ??= structuredClone(result);
        historyHighWater = Math.max(historyHighWater, ...(project.history as HistoryEntry[]).map((entry) => entry.history_entry_id));
        if (pendingSource) {
          const source = pendingSource;
          pendingSource = null;
          const revision = Number(project.revision) + 1;
          const oldHistory = project.history as HistoryEntry[];
          const tracks = project.tracks as Array<{ gain_db: number; effects: Array<{ id: string; plugin_id: { backend: string; id: string }; stable_slot_id: string; enabled: boolean; params: Record<string, number>; state_ref: null; latency_samples: number }>; clips: Array<{ content: { type: string; value: { notes: MidiNote[] } } }> }>;
          const currentNotes = tracks[0].clips[0].content.value.notes;
          if (source === "undo") {
            redoEntry = oldHistory.at(-1) ?? null;
            redoNotes = currentNotes;
            const before = redoEntry?.diff.changes[0]?.before as { type?: string; value?: MidiNote[] } | null;
            tracks[0].clips[0].content.value.notes = before?.type === "notes" && Array.isArray(before.value) ? before.value : currentNotes;
            project.history = oldHistory.slice(0, -1);
            project.revision = revision;
          } else if (source === "redo") {
            if (redoEntry) project.history = [...oldHistory, redoEntry];
            if (redoNotes) tracks[0].clips[0].content.value.notes = redoNotes;
            redoEntry = null;
            redoNotes = null;
            project.revision = revision;
          } else {
          const notes = source === "ai"
            ? [...currentNotes, [addedNote, followupNote, postRedoNote, reducedNote][aiNoteIndex++] ?? reducedNote]
            : source === "ui" ? currentNotes : currentNotes;
          const newHistory = {
            ...historySeed,
            history_entry_id: ++historyHighWater,
            source: source === "ui" ? "ui" : "ai",
            actor: source === "ui" ? { type: "user" } : { type: "ai", session_id: "playwright-session" },
            action_id: source === "ai" ? "partner.write_notes" : source === "mix" ? "partner.set_track_mix"
              : source === "effect_add" ? "partner.add_effect" : source === "effect_params" ? "partner.set_effect_params" : "command.set_clip_gain",
            undo_group: source === "ui" ? null : { id: "playwright-run", label: "AI edit" },
            base_snapshot_id: String(Number(project.revision)),
            resulting_snapshot_id: String(revision),
            diff: { ...historySeed.diff, changes: [source === "mix" ? {
              target: { type: "track", id: "magic-midi-track" }, operation: "set",
              before: { type: "track_mix", value: { gain_db: 0, pan: 0 } }, after: { type: "track_mix", value: { gain_db: -3, pan: 0 } }, quantize_error_samples: null,
            } : source === "effect_add" || source === "effect_params" ? {
              target: { type: "effect", id: "effect-uuid" }, operation: source === "effect_add" ? "add" : "set",
              before: source === "effect_add" ? null : { type: "effect_param", value: 0.2 },
              after: source === "effect_add" ? { type: "effect", value: { id: "effect-uuid", enabled: true } } : { type: "effect_param", value: 0.7 },
              quantize_error_samples: null,
            } : { ...historySeed.diff.changes[0], before: { type: "notes", value: currentNotes }, after: { type: "notes", value: notes } }] },
          } as HistoryEntry;
          project.revision = revision;
          project.history = [...oldHistory, newHistory];
          tracks[0].clips[0].content.value.notes = notes;
          if (source === "effect_add") tracks[0].effects.push({ id: "effect-uuid", plugin_id: { backend: "built_in", id: "reverb" }, stable_slot_id: "slot-1", enabled: true, params: {}, state_ref: null, latency_samples: 0 });
          if (source === "effect_params") tracks[0].effects[0].params = { room: 0.7 };
          if (source === "mix") tracks[0].gain_db = -3;
          }
        }
        (window as Window & { __magicRevision?: number }).__magicRevision = Number(project.revision);
        return structuredClone(project);
      }
      return originalInvoke(command, args);
    };
  }, { initialNote, addedNote, followupNote, postRedoNote, reducedNote, historySeed });

  await page.goto("/");
  await expect(page.locator("#timeline-region-canvas")).toBeVisible();
  await page.locator("#timeline-region-canvas").click({ position: { x: 18, y: 72 } });
  await page.getByRole("tab", { name: "Piano Roll" }).click();
  const region = page.locator('.timeline-region[data-clip-id="magic-midi-clip"]');
  const newNote = page.locator(".grid-note").filter({ hasText: "E4" });
  const emitCommit = async (source: string) => {
    const before = await page.evaluate(() => (window as Window & { __magicRevision?: number }).__magicRevision ?? 0);
    await page.evaluate((nextSource) => window.__TAURI_INTERNALS__!.invoke("magic_test_emit_commit", { source: nextSource }), source);
    await expect.poll(() => page.evaluate(() => (window as Window & { __magicRevision?: number }).__magicRevision ?? 0)).toBeGreaterThan(before);
  };
  await expect(region).toBeVisible();
  await expect(newNote).toHaveCount(0);
  await expect(region).not.toHaveClass(/partner-magic-arrival/);

  await emitCommit("ui");
  await expect(page.locator("[data-revision='2']")).toBeVisible();
  await expect(region).not.toHaveClass(/partner-magic-arrival/);
  await expect(newNote).toHaveCount(0);

  await emitCommit("ai");
  await expect(region).toHaveClass(/partner-magic-arrival/);
  await expect(newNote).toHaveCount(1);
  await expect(newNote).toHaveClass(/partner-magic-note/);
  await expect(region).toHaveCSS("animation-name", "partner-region-arrival");
  await expect(newNote).toHaveCSS("animation-name", "partner-note-arrival");
  await page.screenshot({ path: testInfo.outputPath("partner-magic-arrival.png"), animations: "allow" });
  // A later revision supersedes the active animation immediately, even when Undo removes it.
  await emitCommit("undo");
  await expect(region).not.toHaveClass(/partner-magic-arrival/, { timeout: 250 });
  await expect(page.locator(".grid-note.partner-magic-note")).toHaveCount(0);
  await expect(newNote).toHaveCount(0);
  const followup = page.locator(".grid-note").filter({ hasText: "G4" });
  await emitCommit("ai");
  await expect(followup).toHaveClass(/partner-magic-note/);
  await expect(region).toHaveClass(/partner-magic-arrival/);
  await expect(region).not.toHaveClass(/partner-magic-arrival/, { timeout: 2_500 });

  await emitCommit("undo");
  await expect(followup).toHaveCount(0);
  await emitCommit("redo");
  await expect(followup).toHaveCount(1);
  await expect(followup).not.toHaveClass(/partner-magic-note/);
  const postRedo = page.locator(".grid-note").filter({ hasText: "A4" });
  await emitCommit("ai");
  await expect(postRedo).toHaveClass(/partner-magic-note/);
  await expect(region).toHaveClass(/partner-magic-arrival/);
  await expect(region).not.toHaveClass(/partner-magic-arrival/, { timeout: 2_500 });
  await expect(page.locator(".grid-note.partner-magic-note")).toHaveCount(0);

  await page.emulateMedia({ reducedMotion: "reduce" });
  await emitCommit("ai");
  await expect.poll(() => page.evaluate(() => (window as Window & { __magicRevision?: number }).__magicRevision)).toBeGreaterThanOrEqual(3);
  await expect(region).not.toHaveClass(/partner-magic-arrival/);
  await expect(page.locator(".grid-note.partner-magic-note")).toHaveCount(0);

  await page.emulateMedia({ reducedMotion: "no-preference" });
  await emitCommit("mix");
  await expect(page.locator(".partner-magic-track-arrival")).toHaveCount(1);
  await expect(page.locator(".partner-magic-track-arrival")).toHaveCSS("animation-name", "partner-track-arrival");
  await expect(page.locator(".grid-note").first()).not.toHaveClass(/partner-magic-note/);
  await expect(page.locator(".partner-magic-track-arrival")).toHaveCount(0, { timeout: 2_500 });

  await emitCommit("effect_add");
  await expect(page.locator(".partner-magic-track-arrival")).toHaveCount(1);
  await expect(page.locator(".grid-note").first()).not.toHaveClass(/partner-magic-note/);
  await expect(page.locator(".partner-magic-track-arrival")).toHaveCount(0, { timeout: 2_500 });

  await emitCommit("effect_params");
  await expect(page.locator(".partner-magic-track-arrival")).toHaveCount(1);
  await expect(page.locator(".grid-note").first()).not.toHaveClass(/partner-magic-note/);
});

test("honors reduced motion and does not replay AI history present at project load", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await installTauriFixture(page, initialProject());
  await page.goto("/");
  const region = page.locator('.timeline-region[data-clip-id="magic-midi-clip"]');
  await page.locator("#timeline-region-canvas").click({ position: { x: 18, y: 72 } });
  await page.getByRole("tab", { name: "Piano Roll" }).click();
  await expect(region).toBeVisible();
  await expect(region).not.toHaveClass(/partner-magic-arrival/);
  await expect(page.locator(".grid-note").first()).not.toHaveClass(/partner-magic-note/);
});

declare global {
  interface Window {
    __TAURI_INTERNALS__?: { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
  }
}
