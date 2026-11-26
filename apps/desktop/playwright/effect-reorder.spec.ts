import { expect, test, type Locator, type Page } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

test.use({
  viewport: { width: 1440, height: 1000 },
  launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] },
});

function makeTrack(trackId: string, name: string, prefix: string): TrackDetail {
  return {
    track_id: trackId,
    name,
    kind: "audio",
    gain_db: 0,
    pan: 0,
    mute: false,
    solo: false,
    effects: ["Alpha", "Beta", "Gamma"].map((effectName) => ({
      id: `${prefix}-${effectName.toLowerCase()}`,
      stable_slot_id: `${prefix}-${effectName.toLowerCase()}`,
      plugin_id: { backend: "vst3", id: `/Fixture/${effectName}.vst3` },
      enabled: true,
      params: { preserved_value: effectName === "Beta" ? 0.75 : 0.25 },
      state_ref: { hash: `${prefix}-${effectName}` },
      latency_samples: effectName === "Gamma" ? 96 : 0,
    })),
    plugin_health: [],
    automation: [],
    clips: [],
  };
}

const mixerTarget = makeTrack("mixer-target", "Mixer Target", "mixer");
const inspectorTarget = makeTrack("inspector-target", "Inspector Target", "inspector");
const unaffectedTrack = makeTrack("unaffected", "Unaffected", "other");
const midiTarget: TrackDetail = {
  ...makeTrack("midi-target", "MIDI Target", "midi"),
  kind: "midi",
  effects: [
    {
      id: "midi-synth",
      stable_slot_id: "midi-synth",
      plugin_id: { backend: "built_in", id: "float.synth" },
      enabled: true,
      params: { volume: 0.8 },
      state_ref: { hash: "midi-synth-state" },
      latency_samples: 0,
    },
    ...makeTrack("midi-target", "MIDI Target", "midi").effects.slice(0, 2),
  ],
};
const unknownMidiTarget: TrackDetail = {
  ...makeTrack("unknown-midi-target", "Unknown MIDI Target", "unknown-midi"),
  kind: "midi",
  effects: [{
    id: "unclassified-insert",
    stable_slot_id: "unclassified-insert",
    plugin_id: { backend: "vst3", id: "/Fixture/UnclassifiedInstrument.vst3" },
    enabled: true,
    params: {},
    state_ref: { hash: "unclassified-state" },
    latency_samples: 0,
  }],
};

const knownFixturePlugins = ["Alpha", "Beta", "Gamma"].map((name) => ({
  id: `vst3:/Fixture/${name}.vst3`,
  backend: "vst3",
  name,
  role: "effect",
  available: true,
  enabled: true,
  bundle_path: null,
}));

async function installReorderHistory(page: Page): Promise<void> {
  await page.addInitScript((catalog) => {
    const install = (ipc: NonNullable<typeof window.__TAURI_INTERNALS__>) => {
      const original = ipc.invoke;
      const effectsByTrack = new Map<string, Array<Record<string, unknown>>>();
      let undoSnapshot: { trackId: string; effects: Array<Record<string, unknown>> } | null = null;
      let undoCount = 0;
      let revision = 0;
      const reorderCommands: Array<{ track: string; instances: string[] }> = [];

      ipc.invoke = async (command, args = {}) => {
      if (command === "get_plugin_scan_status") {
        return {
          phase: "ready",
          worker_running: false,
          scan_id: 1,
          discovered: catalog.length,
          stage: null,
          error: null,
        };
      }

      if (command === "get_plugin_catalog") {
        return {
          plugins: catalog,
          status: {
            phase: "ready",
            worker_running: false,
            scan_id: 1,
            discovered: catalog.length,
            stage: null,
            error: null,
          },
        };
      }

      if (command === "query_state") {
        const state = await original(command, args) as {
          revision: number;
          can_undo: boolean;
          tracks: Array<{ track_id: string; effects: Array<Record<string, unknown>> }>;
        };
        const tracks = state.tracks.map((track) => {
          const effects = effectsByTrack.get(track.track_id) ?? track.effects;
          effectsByTrack.set(track.track_id, effects);
          return { ...track, effects };
        });
        return {
          ...state,
          revision: Math.max(state.revision, revision),
          can_undo: undoSnapshot !== null || state.can_undo,
          tracks,
        };
      }

      if (command === "apply_batch") {
        const batch = args.batch as { commands?: Array<{ kind: string; payload: Record<string, unknown> }> };
        const reorder = batch.commands?.find((entry) => entry.kind === "reorder_plugin_chain");
        if (reorder) {
          const trackId = String(reorder.payload.track);
          const instances = reorder.payload.instances as string[];
          const previous = effectsByTrack.get(trackId) ?? [];
          const previousIds = previous.map((effect) => String(effect.id));
          if (instances.length !== previousIds.length || new Set(instances).size !== previousIds.length ||
            previousIds.some((id) => !instances.includes(id))) {
            throw new Error("Fixture rejected an incomplete effect reorder");
          }
          undoSnapshot = { trackId, effects: [...previous] };
          effectsByTrack.set(trackId, instances.map((id) => previous.find((effect) => effect.id === id)!));
          reorderCommands.push({ track: trackId, instances: [...instances] });
          revision += 1;
          return { revision };
        }
      }

      if (command === "undo" && undoSnapshot) {
        effectsByTrack.set(undoSnapshot.trackId, undoSnapshot.effects);
        undoSnapshot = null;
        undoCount += 1;
        revision += 1;
        return null;
      }

      if (command === "test_effect_reorder_snapshot") {
        const orders = Object.fromEntries([...effectsByTrack.entries()].map(([trackId, effects]) => [
          trackId,
          effects.map((effect) => String(effect.id)),
        ]));
        const details = Object.fromEntries([...effectsByTrack.entries()].map(([trackId, effects]) => [
          trackId,
          effects.map((effect) => ({
            id: String(effect.id),
            params: effect.params,
            state_ref: effect.state_ref,
            latency_samples: effect.latency_samples,
            enabled: effect.enabled,
          })),
        ]));
        return { orders, details, reorderCommands, undoCount, canUndo: undoSnapshot !== null };
      }

        return original(command, args);
      };
    };

    if (window.__TAURI_INTERNALS__) {
      install(window.__TAURI_INTERNALS__);
      return;
    }

    let current: NonNullable<typeof window.__TAURI_INTERNALS__> | undefined;
    Object.defineProperty(window, "__TAURI_INTERNALS__", {
      configurable: true,
      get: () => current,
      set: (value: NonNullable<typeof window.__TAURI_INTERNALS__> | undefined) => {
        current = value;
        if (current) install(current);
      },
    });
  }, knownFixturePlugins);
}

interface ReorderSnapshot {
  orders: Record<string, string[]>;
  details: Record<string, Array<{
    id: string;
    params: Record<string, number>;
    state_ref: { hash: string } | null;
    latency_samples: number;
    enabled: boolean;
  }>>;
  reorderCommands: Array<{ track: string; instances: string[] }>;
  undoCount: number;
  canUndo: boolean;
}

async function readFixture(page: Page): Promise<ReorderSnapshot> {
  return page.evaluate(() => window.__TAURI_INTERNALS__!.invoke("test_effect_reorder_snapshot") as Promise<ReorderSnapshot>);
}

async function pointerDrag(page: Page, source: Locator, target: Locator): Promise<void> {
  await source.scrollIntoViewIfNeeded();
  await target.scrollIntoViewIfNeeded();
  const sourceBox = await source.boundingBox();
  const targetBox = await target.boundingBox();
  if (!sourceBox || !targetBox) throw new Error("Effect reorder handle is not visible");
  const from = { x: sourceBox.x + sourceBox.width / 2, y: sourceBox.y + sourceBox.height / 2 };
  const to = { x: targetBox.x + targetBox.width / 2, y: targetBox.y + targetBox.height / 2 };
  await expect.poll(() => source.evaluate((element, point) => {
    const hit = document.elementFromPoint(point.x, point.y);
    return hit !== null && (hit === element || element.contains(hit));
  }, from)).toBe(true);
  await expect.poll(() => target.evaluate((element, point) => {
    const hit = document.elementFromPoint(point.x, point.y);
    return hit !== null && (hit === element || element.contains(hit));
  }, to)).toBe(true);
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y, { steps: 10 });
  await expect(page.locator(".plugin-insert-row.dragging")).toHaveCount(1);
  await expect(page.locator(".plugin-insert-row.drop-target")).toHaveCount(1);
  await page.mouse.up();
}

async function assertUndoRestoresInstances(
  page: Page,
  chain: string[],
  targetTrackId: string,
  originalOrder: string[],
  originalDetails: ReorderSnapshot["details"][string],
): Promise<void> {
  const afterReorder = await readFixture(page);
  expect(afterReorder.orders[targetTrackId]).toEqual(chain);
  expect(afterReorder.canUndo).toBe(true);
  await expect(page.getByRole("button", { name: "Undo", exact: true })).toBeEnabled();
  await page.getByRole("button", { name: "Undo", exact: true }).click();
  await expect.poll(async () => (await readFixture(page)).orders[targetTrackId]).toEqual(originalOrder);
  const afterUndo = await readFixture(page);
  expect(afterUndo.undoCount).toBe(1);
  expect(afterUndo.canUndo).toBe(false);
  expect(afterUndo.details[targetTrackId]).toEqual(originalDetails);
  await expect(page.getByRole("button", { name: "Undo", exact: true })).toBeDisabled();
}

test("Mixer drag reorders existing effect instances on the selected track and one Undo restores them", async ({ page }) => {
  await installTauriFixture(page, { tracks: [mixerTarget, unaffectedTrack] });
  await installReorderHistory(page);
  await page.goto("/");
  await expect(page.locator(".project-start")).toBeHidden();
  await page.getByRole("tab", { name: "Mixer", exact: true }).click();

  const strip = page.locator(".mixer-strips .channel-strip").filter({ has: page.getByRole("button", { name: "Mixer Target", exact: true }) });
  await expect(strip).toHaveCount(1);
  await strip.getByRole("button", { name: "Mixer Target", exact: true }).click();
  const slots = strip.locator(".insert-slot");
  await expect(slots).toHaveCount(3);
  await expect(slots.locator(".insert-name")).toHaveText(["Alpha", "Beta", "Gamma"]);
  const beforeReorder = await readFixture(page);
  await pointerDrag(page, slots.first().locator(".insert-name"), slots.last().locator(".insert-name"));

  await expect(slots.locator(".insert-name")).toHaveText(["Beta", "Gamma", "Alpha"]);
  await expect(strip).toHaveClass(/selected/);
  const afterReorder = await readFixture(page);
  expect(afterReorder.reorderCommands).toEqual([{ track: "mixer-target", instances: ["mixer-beta", "mixer-gamma", "mixer-alpha"] }]);
  expect(afterReorder.details["mixer-target"]).toEqual([
    beforeReorder.details["mixer-target"][1],
    beforeReorder.details["mixer-target"][2],
    beforeReorder.details["mixer-target"][0],
  ]);
  expect(afterReorder.orders.unaffected).toEqual(["other-alpha", "other-beta", "other-gamma"]);
  expect(afterReorder.orders["mixer-target"]).toEqual(["mixer-beta", "mixer-gamma", "mixer-alpha"]);

  await assertUndoRestoresInstances(page, ["mixer-beta", "mixer-gamma", "mixer-alpha"], "mixer-target", ["mixer-alpha", "mixer-beta", "mixer-gamma"], beforeReorder.details["mixer-target"]);
  await expect(slots.locator(".insert-name")).toHaveText(["Alpha", "Beta", "Gamma"]);
  expect((await readFixture(page)).orders.unaffected).toEqual(["other-alpha", "other-beta", "other-gamma"]);
});

test("Inspector drag reorders only its selected channel and one Undo restores the original chain", async ({ page }) => {
  await installTauriFixture(page, { tracks: [inspectorTarget, unaffectedTrack] });
  await installReorderHistory(page);
  await page.goto("/");
  await expect(page.locator(".project-start")).toBeHidden();
  await page.locator(".track-header-title").getByText("Inspector Target", { exact: true }).click();

  await page.getByTestId("ci-track-panel").getByRole("tab", { name: "Inserts", exact: true }).click();
  const inspector = page.locator(".browser-pane .real-device-chain");
  const cards = inspector.locator(".rack-device");
  await expect(cards).toHaveCount(3);
  await expect(cards.locator(".device-card-compact-editor")).toHaveText(["Alpha", "Beta", "Gamma"]);
  const beforeReorder = await readFixture(page);
  await pointerDrag(page, cards.first().locator(".device-card-compact-editor"), cards.last().locator(".device-card-compact-editor"));

  await expect(cards.locator(".device-card-compact-editor")).toHaveText(["Beta", "Gamma", "Alpha"]);
  await expect(page.getByRole("textbox", { name: "Rename Inspector Target" })).toHaveValue("Inspector Target");
  const afterReorder = await readFixture(page);
  expect(afterReorder.reorderCommands).toEqual([{ track: "inspector-target", instances: ["inspector-beta", "inspector-gamma", "inspector-alpha"] }]);
  expect(afterReorder.details["inspector-target"]).toEqual([
    beforeReorder.details["inspector-target"][1],
    beforeReorder.details["inspector-target"][2],
    beforeReorder.details["inspector-target"][0],
  ]);
  expect(afterReorder.orders.unaffected).toEqual(["other-alpha", "other-beta", "other-gamma"]);

  await assertUndoRestoresInstances(page, ["inspector-beta", "inspector-gamma", "inspector-alpha"], "inspector-target", ["inspector-alpha", "inspector-beta", "inspector-gamma"], beforeReorder.details["inspector-target"]);
  await expect(cards.locator(".device-card-compact-editor")).toHaveText(["Alpha", "Beta", "Gamma"]);
});

test("Mixer and Inspector keep instrument and effect inserts in separate groups", async ({ page }) => {
  await installTauriFixture(page, { tracks: [midiTarget, unaffectedTrack] });
  await installReorderHistory(page);
  await page.goto("/");
  await expect(page.locator(".project-start")).toBeHidden();

  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  await page.locator(".track-header-title").getByText("MIDI Target", { exact: true }).click();
  const strip = page.locator(".mixer-strips .channel-strip").filter({ has: page.getByRole("button", { name: "MIDI Target", exact: true }) });
  const mixerInstruments = strip.locator(".instrument-insert-group");
  const mixerEffects = strip.locator(".effect-insert-group");
  await expect(mixerInstruments.locator(".insert-name")).toHaveText(["Float Synth"]);
  await expect(mixerEffects.locator(".insert-name")).toHaveText(["Alpha", "Beta"]);
  const beforeReorder = await readFixture(page);
  await pointerDrag(page, mixerEffects.locator(".insert-name").first(), mixerEffects.locator(".insert-name").last());
  await expect(mixerEffects.locator(".insert-name")).toHaveText(["Beta", "Alpha"]);
  await expect(mixerInstruments.locator(".insert-name")).toHaveText(["Float Synth"]);

  await page.getByTestId("ci-track-panel").getByRole("tab", { name: "Inserts", exact: true }).click();
  const inspectorChain = page.locator(".browser-pane .real-device-chain");
  const inspectorInstruments = inspectorChain.locator(".device-chain-instruments");
  const inspectorEffects = inspectorChain.locator(".device-chain-effects");
  await expect(inspectorChain.getByRole("group", { name: "Instrument", exact: true })).toBeVisible();
  await expect(inspectorChain.getByRole("group", { name: "Effect", exact: true })).toBeVisible();
  await expect(inspectorInstruments.locator(".device-card-compact-editor")).toHaveText(["Float Synth"]);
  await expect(inspectorEffects.locator(".device-card-compact-editor")).toHaveText(["Beta", "Alpha"]);
  const state = await readFixture(page);
  expect(state.orders["midi-target"]).toEqual(["midi-synth", "midi-beta", "midi-alpha"]);
  expect(state.reorderCommands).toEqual([{ track: "midi-target", instances: ["midi-synth", "midi-beta", "midi-alpha"] }]);
  expect(state.details["midi-target"]).toEqual([
    beforeReorder.details["midi-target"][0],
    beforeReorder.details["midi-target"][2],
    beforeReorder.details["midi-target"][1],
  ]);
  expect((await readFixture(page)).orders.unaffected).toEqual(["other-alpha", "other-beta", "other-gamma"]);
});

test("unknown MIDI insert stays unconfirmed and cannot be treated as a second instrument", async ({ page }) => {
  await installTauriFixture(page, { tracks: [unknownMidiTarget] });
  await installReorderHistory(page);
  await page.goto("/");
  await expect(page.locator(".project-start")).toBeHidden();

  await page.getByRole("tab", { name: "Mixer", exact: true }).click();
  await page.locator(".track-header-title").getByText("Unknown MIDI Target", { exact: true }).click();

  const strip = page.locator(".mixer-strips .channel-strip").filter({
    has: page.getByRole("button", { name: "Unknown MIDI Target", exact: true }),
  });
  const unconfirmed = strip.locator(".unknown-insert-group");
  await expect(unconfirmed).toBeVisible();
  await expect(unconfirmed).toHaveAttribute("aria-label", "Unconfirmed");
  const unknownRow = unconfirmed.locator(".plugin-insert-row");
  await expect(unknownRow).toHaveCount(1);
  await expect(unknownRow).not.toHaveAttribute("data-pointer-reorder-index", /.+/);
  await expect(unknownRow.locator(".plugin-insert-name")).not.toHaveAttribute("aria-keyshortcuts", /.+/);
  await expect(strip.getByRole("button", { name: "Instrument browser", exact: true })).toHaveCount(0);

  await page.getByTestId("ci-track-panel").getByRole("tab", { name: "Inserts", exact: true }).click();
  const inspectorChain = page.locator(".browser-pane .real-device-chain");
  const inspectorUnknown = inspectorChain.locator(".device-chain-unknown");
  await expect(inspectorUnknown).toBeVisible();
  await expect(inspectorUnknown).toHaveAttribute("aria-label", "Unconfirmed");
  const inspectorUnknownRow = inspectorUnknown.locator("[role=listitem]");
  await expect(inspectorUnknownRow).toHaveCount(1);
  await expect(inspectorUnknownRow).not.toHaveAttribute("data-pointer-reorder-index", /.+/);
  await expect(inspectorUnknownRow).not.toHaveAttribute("aria-keyshortcuts", /.+/);
  await expect(inspectorChain.getByRole("button", { name: "Instrument browser", exact: true })).toHaveCount(0);

  await inspectorUnknownRow.locator(".device-card-compact-editor").focus();
  await page.keyboard.press("Alt+ArrowDown");
  const state = await readFixture(page);
  expect(state.orders["unknown-midi-target"]).toEqual(["unclassified-insert"]);
  expect(state.reorderCommands).toEqual([]);
});
