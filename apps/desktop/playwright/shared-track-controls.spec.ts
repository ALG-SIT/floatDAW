import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { TrackDetail } from "../src/types";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

const tracks: TrackDetail[] = ["Piano", "Bass"].map((name, index) => ({
  track_id: name.toLowerCase(),
  name,
  kind: "midi",
  gain_db: 0,
  pan: 0,
  mute: false,
  solo: false,
  effects: [],
  plugin_health: [],
  automation: [],
  clips: [],
}));

test("Inspector and Mixer share track controls and keep the selected channel in sync", async ({ page }) => {
  await installTauriFixture(page, { tracks });
  await page.addInitScript(() => {
    const ipc = window.__TAURI_INTERNALS__!;
    const original = ipc.invoke;
    let revision = 0;
    const overrides = new Map<string, { gain_db?: number; mute?: boolean; solo?: boolean }>();
    ipc.invoke = async (command, args = {}) => {
      if (command === "query_state") {
        const state = await original(command, args) as {
          revision: number;
          tracks: Array<{ track_id: string; gain_db: number; mute: boolean; solo: boolean }>;
        };
        return {
          ...state,
          revision: Math.max(state.revision, revision),
          tracks: state.tracks.map(track => ({ ...track, ...overrides.get(track.track_id) })),
        };
      }
      if (command === "apply_batch") {
        const batch = args.batch as { commands?: Array<{ kind: string; payload: Record<string, unknown> }> };
        for (const entry of batch.commands ?? []) {
          if (entry.kind !== "set_track_param") continue;
          const trackId = String(entry.payload.track);
          const value = entry.payload.value as { type: string; value: number | boolean };
          const current = overrides.get(trackId) ?? {};
          if (value.type === "volume") current.gain_db = Number(value.value);
          else if (value.type === "mute") current.mute = Boolean(value.value);
          else if (value.type === "solo") current.solo = Boolean(value.value);
          overrides.set(trackId, current);
        }
        const result = await original(command, args) as { revision?: number } | null;
        revision = Math.max(revision + 1, result?.revision ?? 0);
        return { ...(result ?? {}), revision };
      }
      return original(command, args);
    };
  });

  await page.goto("/");
  await expect(page.locator(".project-start")).toBeHidden();
  await page.locator(".track-header-title").getByText("Piano", { exact: true }).click();

  const inspector = page.locator(".browser-pane .inspector-strip:first-child .track-channel-controls-compact");
  await expect(inspector).toBeVisible();
  await expect(inspector.locator(".fader-travel")).toHaveCount(1);
  const inspectorFader = inspector.locator(".fader-travel");
  await inspectorFader.focus();
  await page.keyboard.press("ArrowUp");
  await expect(inspectorFader).toHaveAttribute("aria-valuenow", "0.5");

  const mixerTab = page.locator(".bottom-dock").getByRole("tab", { name: "Mixer", exact: true });
  await mixerTab.click();
  const pianoStrip = page.locator(".channel-strip").filter({ has: page.getByRole("button", { name: "Piano" }) });
  await expect(pianoStrip.locator(".track-channel-controls-compact")).toBeVisible();
  const mixerFader = pianoStrip.locator(".fader-travel");
  await expect(mixerFader).toHaveAttribute("aria-valuenow", "0.5");

  await pianoStrip.getByRole("button", { name: "Piano, Mute", exact: true }).click();
  await expect(pianoStrip.getByRole("button", { name: "Piano, Mute", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(inspector.getByRole("button", { name: "Piano, Mute", exact: true })).toHaveAttribute("aria-pressed", "true");
  await inspector.getByRole("button", { name: "Piano, Solo", exact: true }).click();
  await expect(pianoStrip.getByRole("button", { name: "Piano, Solo", exact: true })).toHaveAttribute("aria-pressed", "true");

  const bassStrip = page.locator(".channel-strip").filter({ has: page.getByRole("button", { name: "Bass", exact: true }) });
  await bassStrip.getByRole("button", { name: "Bass", exact: true }).click();
  await expect(bassStrip).toHaveClass(/selected/);
  const selectedInspector = page.locator(".browser-pane .inspector-strip:first-child .track-channel-controls-compact");
  await expect(selectedInspector.getByRole("button", { name: "Bass, Mute", exact: true })).toBeVisible();

  const addEffect = bassStrip.locator(".inserts-add-btn");
  await expect(addEffect).toHaveAccessibleName("+ Add Effect");
  // Clicking Mute scrolls down; the Bass name remains clickable because it is
  // sticky. Tabbing from the name must reveal the inserts under that header.
  await page.keyboard.press("Tab"); // Add Instrument
  await page.keyboard.press("Tab"); // Add Effect
  await expect(addEffect).toBeFocused();
  await expect.poll(() => addEffect.evaluate(element => {
    const rect = element.getBoundingClientRect();
    return document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2) === element;
  })).toBe(true);
  await addEffect.click();
  await expect(addEffect).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator(".plugin-catalog-browser")).toHaveCount(1);
  await expect(page.getByRole("dialog", { name: "Effect browser", exact: true })).toBeVisible();
});