import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import parameters from "./deviceEditorParameters.json" with { type: "json" };

for (const [id, params] of Object.entries(parameters)) {
  test(`${id} fits the 780×600 editor`, async ({ page }) => {
    await page.setViewportSize({ width: 780, height: 600 });
    await installTauriFixture(page);
    await page.addInitScript(({ id, params }) => {
      const tauri = Reflect.get(window, "__TAURI_INTERNALS__");
      const original = tauri.invoke;
      tauri.invoke = (command: string, args: unknown) => {
        if (command === "get_plugin_editor_state") return Promise.resolve({ instance_id: "device-frame", plugin_id: { backend: "built_in", id }, name: id, enabled: true, revision: 1, sample_rate: 48000, parameters: params });
        if (command === "get_plugin_editor_meters") return Promise.resolve(null);
        return original(command, args);
      };
    }, { id, params });
    await page.goto("/?plugin-editor=device-frame");
    const host = page.getByTestId("builtin-device");
    await expect(host).toBeVisible();
    const geometry = await host.evaluate((element) => ({
      outside: [...element.querySelectorAll("button,input,select,[tabindex='0']")].flatMap(e => {
        const r = e.getBoundingClientRect();
        return r.width && (r.left < -1 || r.top < -1 || r.right > innerWidth + 1 || r.bottom > innerHeight + 1) ? [e.getAttribute("aria-label") ?? e.textContent] : [];
      }),
      verticalScroll: [...document.querySelectorAll(".plugin-editor-container, .plugin-editor-container *")].filter(e => ["auto", "scroll"].includes(getComputedStyle(e).overflowY) && e.scrollHeight > e.clientHeight + 1).map(e => e.className),
    }));
    expect(geometry).toEqual({ outside: [], verticalScroll: [] });
    if (id === "float.drums") {
      const gaps = await host.locator(".drum-fader-lane").evaluateAll(lanes => lanes.map(lane => {
        const fader = lane.querySelector("input")!.getBoundingClientRect();
        const meter = lane.querySelector(".drum-level-meter")!.getBoundingClientRect();
        return meter.left - fader.right;
      }));
      expect(gaps).toEqual(Array(9).fill(4));
    }
    // Stretched displays keep round handles round and never cover the plot with the idle note.
    await page.waitForTimeout(100);
    const shapes = await host.evaluate(element => {
      const stretched = [...element.querySelectorAll('svg[preserveAspectRatio="none"]')];
      const ovals = stretched.flatMap(svg => [...svg.querySelectorAll("circle")].flatMap(circle => {
        const r = circle.getBoundingClientRect();
        return r.width > 4 && Math.abs(r.width - r.height) > 1.5 ? [`${r.width.toFixed(1)}x${r.height.toFixed(1)}`] : [];
      }));
      const idle = element.querySelector(".device-screen-idle")?.getBoundingClientRect();
      const covered = idle ? stretched.some(svg => {
        const r = svg.getBoundingClientRect();
        return idle.left < r.right && idle.right > r.left && idle.top < r.bottom && idle.bottom > r.top;
      }) : false;
      return { ovals, covered };
    });
    expect(shapes).toEqual({ ovals: [], covered: false });
    await expect(page.locator(".settings-bar .setting-name")).toBeVisible();
    await expect(page.locator(".device-frame-close, .device-frame-kind, .plugin-editor-title")).toHaveCount(0);
    const stage = host.locator(".device-layout > .device-stage, .device-layout > .device-screen").first();
    if (await stage.count()) {
      const bounds = await stage.boundingBox();
      expect(bounds?.height).toBeGreaterThan(45);
    }
    await page.setViewportSize({ width: 360, height: 280 });
    const narrow = await host.evaluate(element => ({
      pageWidth: document.documentElement.scrollWidth,
      below: [...element.querySelectorAll("button,input,select,[tabindex='0']")].flatMap(e => {
        // The sampler scrolls its deck independently to preserve key height.
        if (e.closest(".device-synth > .device-controls-row, .device-sampler .sampler-deck")) return [];
        const r = e.getBoundingClientRect();
        return r.height && r.bottom > innerHeight + 1 ? [e.getAttribute("aria-label") ?? e.textContent] : [];
      }),
    }));
    expect(narrow).toEqual({ pageWidth: 360, below: [] });
    if (id === "float.sampler") {
      await host.locator(".sampler-more > button").click();
      await expect(host.locator('[data-param="velocity_sensitivity"]')).toBeVisible();
      const last = host.locator(".sampler-deck input.knob").last();
      await last.scrollIntoViewIfNeeded();
      await expect(last).toBeInViewport();
      await expect(host.locator('.sampler-keys [data-key="60"]')).toBeInViewport();
    }
  });
}
