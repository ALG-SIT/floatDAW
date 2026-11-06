import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { openContextPanel } from "./workspaceHelpers";

// Synthetic IPC events exercise rendering only, not audio measurement or provider access.
test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

for (const width of [1280, 1920]) {
  test(`keeps ACP measurement scope and stale revision readable at ${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: 900 });
    await installTauriFixture(page);
    await page.addInitScript(() => {
      const internals = window.__TAURI_INTERNALS__!;
      const original = internals.invoke.bind(internals);
      let sent = false;
      internals.invoke = async (command, args = {}) => {
        if (command !== "acp_request") return original(command, args);
        const request = args.request as { action: string };
        if (request.action === "connect") return { connection: "measurement-fixture", session_id: "fixture", initialize: {}, session: {} };
        if (request.action === "poll") {
          if (sent) return { connected: true, events: [] };
          sent = true;
          return { connected: true, events: [{ type: "float_tool", id: "measurement-fixture", method: "analyze_audio", status: "completed", input: {}, outcome: {
            render_scope: "isolated_clip", measurement_revision: 17, observed_revision: 19,
            range: { start_sample: 48000, end_sample: 144000 }, project_end_sample: 240000,
            fidelity: { status: "degraded" }, clipping_interval_count: 2,
            full_project_analysis: false, true_peak_dbtp: 6.3,
            path: "/private/DO_NOT_RENDER_SECRET.wav", audio: [0.5, -0.5],
          } }] };
        }
        return {};
      };
    });
    await page.goto("/");
    await page.getByRole("button", { name: /^Empty project/ }).click();
    await openContextPanel(page);
    await page.locator('[name="partner-backend"]').selectOption("codex");
    const panel = page.locator(".acp-panel:visible");
    await expect(panel.getByRole("checkbox")).toHaveCount(0);
    await panel.getByRole("button", { name: "Connect Codex" }).click();
    const detail = panel.locator(".partner-activity-detail");
    for (const text of ["scope isolated clip", "measurement r17", "observed r19", "range 48000–144000 samples", "project end 240000 samples", "fidelity degraded", "clipping 2", "partial project", "6.30 dBTP"]) {
      await expect(detail).toContainText(text);
    }
    await expect(panel).not.toContainText("DO_NOT_RENDER_SECRET");
    await expect(detail).toBeInViewport();
    const geometry = await detail.evaluate(node => {
      const box = node.getBoundingClientRect();
      const parent = node.closest(".acp-panel")!.getBoundingClientRect();
      return { width: box.width, height: box.height, x: box.x, right: box.right, parentX: parent.x, parentRight: parent.right, overflow: node.scrollWidth > node.clientWidth + 1 };
    });
    expect(geometry.width).toBeGreaterThan(220);
    expect(geometry.height).toBeLessThan(220);
    expect(geometry.x).toBeGreaterThanOrEqual(geometry.parentX);
    expect(geometry.right).toBeLessThanOrEqual(geometry.parentRight);
    expect(geometry.overflow).toBe(false);
    const screenshot = testInfo.outputPath(`acp-measurement-${width}.png`);
    await panel.screenshot({ path: screenshot });
    await testInfo.attach("ACP measurement provenance (synthetic rendering fixture)", { path: screenshot, contentType: "image/png" });
  });
}
