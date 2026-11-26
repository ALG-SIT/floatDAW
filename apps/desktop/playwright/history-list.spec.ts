import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { HistoryEntry } from "../src/types";

const volume = (id: number, before: number, after: number, group?: string): HistoryEntry => ({
  history_entry_id: id, label: `Gain ${id}`, timestamp: Date.UTC(2026, 10, 26, 13, 29),
  actor: group ? { type: "ai", session_id: "session" } : { type: "user" },
  undo_group: group ? { id: group, label: "Balance mix" } : null,
  source: group ? "ai" : "ui", action_id: "set_track_param", undo_label: "Gain",
  base_snapshot_id: `before-${id}`, resulting_snapshot_id: `after-${id}`,
  diff_summary: { change_count: 1, affected_entities: 1, destructive_effects: 0, operations: ["set"] },
  diff: { impact: { affected_entities: 1, destructive_effects: 0 }, changes: [{
    target: { type: "track", id: "bass" }, operation: "set", quantize_error_samples: null,
    before: { type: "track_param", value: { type: "volume", value: before } },
    after: { type: "track_param", value: { type: "volume", value: after } },
  }] },
});

test("redoing to a filtered row reapplies hidden groups without overshooting", async ({ page }) => {
  const redo_history = [volume(2, 1, 2, "ai"), volume(3, 2, 3, "ai"), volume(4, 3, 4), volume(5, 4, 5)];
  await installTauriFixture(page, { tracks: [{ track_id: "bass", name: "Bass", kind: "audio", gain_db: 1, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] }], history: [volume(1, 0, 1)], redo_history, revision: 9, can_undo: true, can_redo: true });
  await page.goto("/");
  await page.locator(".context-toggle").click();
  await page.getByRole("tab", { name: "History" }).click();
  const panel = page.locator("#context-panel-history");
  const target = panel.getByRole("button", { name: /Redo to here · Gain 4/ });
  const newest = panel.getByRole("button", { name: /Redo to here · Gain 5/ });
  await expect(panel.getByText("Undone edits · 4")).toBeVisible();
  await expect(target).toBeVisible();
  expect((await newest.boundingBox())!.y).toBeLessThan((await target.boundingBox())!.y);
  expect((await target.boundingBox())!.y).toBeLessThan((await panel.getByText("Current", { exact: true }).boundingBox())!.y);
  await panel.getByRole("button", { name: "You", exact: true }).click();
  await expect(panel.getByText("Balance mix")).toHaveCount(0);
  await target.hover();
  await expect(target.getByText("Redo to here")).toBeVisible();
  await target.getByText("Gain 4").click();
  await expect(target).toHaveCount(0);
  await expect(newest).toBeVisible();
  await expect(panel.getByTestId("history-session-list").getByText("Gain 4")).toBeVisible();
  await panel.getByRole("button", { name: "All", exact: true }).click();
  await expect(panel.getByTestId("history-session-list").getByText("Balance mix")).toBeVisible();
  await newest.focus();
  await page.keyboard.press("Enter");
  await expect(newest).toHaveCount(0);
  await expect(panel.getByText(/Undone edits ·/)).toHaveCount(0);
  await expect(panel.getByText(/discards/)).toHaveCount(0);
});

test("a declined redo stops before later history steps", async ({ page }) => {
  await installTauriFixture(page, {
    tracks: [{ track_id: "bass", name: "Bass", kind: "audio", gain_db: 1, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] }],
    history: [volume(1, 0, 1)], redo_history: [volume(2, 1, 2), volume(3, 2, 3), volume(4, 3, 4)],
    revision: 8, can_undo: true, can_redo: true,
  }, { cancelHistoryRedoAt: 2 });
  await page.goto("/");
  await page.locator(".context-toggle").click();
  await page.getByRole("tab", { name: "History" }).click();
  const panel = page.locator("#context-panel-history");
  const target = panel.getByRole("button", { name: "Redo to here · Gain 4" });
  await target.click();
  await expect(panel.getByText("Undone edits · 2")).toBeVisible();
  await expect(panel.getByRole("button", { name: "Redo to here · Gain 3" })).toBeVisible();
  await expect(target).toBeEnabled();
});

for (const cancel of [false, true]) {
  test(`history preserves undo boundaries across filters${cancel ? " and stops on cancellation" : ""}`, async ({ page }) => {
    const history = [volume(5, -2, -3), volume(4, 0, -2), volume(3, 0, 1, "ai"), volume(2, 0, 1, "ai"), volume(1, 0, 1)];
    await installTauriFixture(page, { tracks: [{ track_id: "bass", name: "Bass", kind: "audio", gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] }], history, revision: 5, can_undo: true, prior_history: [{
      history_entry_id: 1, revision: 1, actor: "user", label: "Earlier project edit", command_kinds: ["rename_track"], timestamp: history[0].timestamp,
    }] }, { cancelHistoryUndoAt: cancel ? 2 : undefined });
    await page.goto("/");
    await page.locator(".context-toggle").click();
    await page.getByRole("tab", { name: "History" }).click();
    const panel = page.locator("#context-panel-history");
    await expect(panel.getByText("Current", { exact: true })).toBeVisible();
    await expect(panel.getByText("0.0 → -3.0 dB", { exact: false })).toBeVisible();
    await expect(panel.getByText("Gain 4", { exact: true })).toHaveCount(0);
    await expect(panel.getByText("Earlier project edit")).toBeHidden();
    await panel.getByRole("button", { name: /Earlier sessions/ }).click();
    await expect(panel.getByText("Earlier project edit")).toBeVisible();
    await panel.getByRole("button", { name: "AI", exact: true }).click();
    await expect(panel.getByText("Balance mix")).toBeVisible();
    await expect(panel.getByText("Gain 5")).toHaveCount(0);
    await panel.getByRole("button", { name: "Undo group" }).focus();
    await page.keyboard.press("Enter");
    await panel.getByRole("button", { name: "All", exact: true }).click();
    if (cancel) {
      await expect(panel.getByText("Gain 4", { exact: true })).toBeVisible();
      await expect(panel.getByText("Balance mix")).toBeVisible();
    } else {
      await expect(panel.getByTestId("history-session-list").getByText("Balance mix")).toHaveCount(0);
      await expect(panel.getByTestId("history-redo-list").getByText("Balance mix")).toBeVisible();
      await expect(panel.getByText("Gain 1", { exact: true })).toBeVisible();
      await expect(panel.getByTestId("history-session-list").getByText("Gain 4", { exact: true })).toHaveCount(0);
    }
  });
}
