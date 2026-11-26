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
      await expect(panel.getByText("Balance mix")).toHaveCount(0);
      await expect(panel.getByText("Gain 1", { exact: true })).toBeVisible();
      await expect(panel.getByText("Gain 4", { exact: true })).toHaveCount(0);
    }
  });
}
