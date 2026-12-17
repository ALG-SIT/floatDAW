import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import type { PluginEditorState } from "../src/types";

test("detached built-in power commits once and reflects an external undo", async ({ page }) => {
  await page.setViewportSize({ width: 780, height: 600 });
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__") as { invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown> };
    const invoke = ipc.invoke;
    const state: PluginEditorState = { instance_id: "synth-1", plugin_id: { backend: "built_in", id: "float.synth" }, name: "Float Synth", enabled: true, revision: 2, graph_generation: 1, sample_rate: 48000, parameters: [], media_slots: [] };
    ipc.invoke = async (command, args = {}) => {
      if (command === "get_plugin_editor_state") return { ...state };
      if (command === "get_plugin_editor_meters") return null;
      if (command === "set_plugin_editor_enabled") {
        if (args.instanceId !== state.instance_id || args.baseRevision !== 2 || state.revision !== 2 || args.enabled !== false) throw new Error("Unexpected power edit");
        state.revision++;
        state.enabled = false;
        return { ...state };
      }
      return invoke(command, args);
    };
    window.addEventListener("test-external-undo", () => { state.revision++; state.enabled = true; });
  });
  await page.goto("/?plugin-editor=synth-1");
  const power = page.locator("button.device-frame-power");
  await expect(power).toHaveAttribute("aria-pressed", "true");
  await power.click();
  await expect(power).toHaveAttribute("aria-pressed", "false");
  await expect(page.locator(".device-frame-bypass-badge")).toHaveCount(0);
  await page.evaluate(() => window.dispatchEvent(new Event("test-external-undo")));
  await expect(power).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".device-frame-bypass-badge")).toHaveCount(0);
  await expect(page.getByRole("alert")).toHaveCount(0);
});
