// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  PluginEditorPage,
  isExactPluginNotFoundError,
  getBackendLabel,
  getPluginDisplayName,
  getParamDisplayName,
  sanitizeUnit,
  formatPluginIdName,
  cleanParamName,
  computeParamStepAndFormat,
} from "./PluginEditorPage";
import { I18nProvider } from "../i18n";
import { SYNTH_PRESETS } from "./SynthDevice";
import type { PluginEditorState } from "../types";

// Configure React 19 act environment
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

const mockWebviewClose = vi.fn();
vi.mock("@tauri-apps/api/webviewWindow", () => ({
  getCurrentWebviewWindow: () => ({
    close: mockWebviewClose,
  }),
}));

function setNativeInputValue(element: HTMLInputElement, value: string) {
  const valueSetter = Object.getOwnPropertyDescriptor(
    window.HTMLInputElement.prototype,
    "value",
  )?.set;
  valueSetter?.call(element, value);
  element.dispatchEvent(new Event("input", { bubbles: true }));
  element.dispatchEvent(new Event("change", { bubbles: true }));
}

function dispatchPointerUp(element: HTMLElement) {
  try {
    element.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
  } catch {
    element.dispatchEvent(new Event("pointerup", { bubbles: true }));
  }
  element.dispatchEvent(new Event("blur", { bubbles: true }));
}

describe("PluginEditorPage", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  const defaultState: PluginEditorState = {
    instance_id: "inst-123",
    name: "Float Compressor",
    plugin_id: {
      backend: "builtin",
      id: "float.comp",
    },
    enabled: true,
    revision: 1,
    sample_rate: 48_000,
    media_slots: [],
    parameters: [
      {
        id: "threshold",
        name: "Threshold",
        unit: "dB",
        minimum: -60,
        maximum: 0,
        default_value: -20,
        value: -18,
      },
      {
        id: "ratio",
        name: "Ratio",
        unit: ":1",
        minimum: 1,
        maximum: 20,
        default_value: 4,
        value: 4,
      },
    ],
  };

  async function openSettings() {
    mockInvoke.mockResolvedValueOnce({ presets: [] });
    await act(async () => { container.querySelector<HTMLButtonElement>(".setting-name")!.click(); });
  }

  beforeEach(() => {
    vi.useFakeTimers();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    mockInvoke.mockReset();
    mockWebviewClose.mockReset();
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
    vi.useRealTimers();
  });

  const renderPage = async (instanceId = "inst-123", pollIntervalMs = 500) => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <PluginEditorPage
            instanceId={instanceId}
            pollIntervalMs={pollIntervalMs}
          />
        </I18nProvider>,
      );
    });
  };

  it("saves a private copy, recalls its default and only replaces the selected user setting", async () => {
    let current = defaultState;
    const saved: { preset_id: string; name: string; partner: boolean; is_default: boolean; values: Record<string, number> }[] = [];
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "get_plugin_editor_state") return current;
      if (cmd === "plugin_editor_setting") {
        const req = args.request;
        if (req.action === "list") return { presets: [...saved] };
        const row = { ...req, preset_id: `builtin:${saved.length}`, values: Object.fromEntries(current.parameters.map(p => [p.id, p.value])) };
        saved.push(row);
        return row;
      }
      if (cmd === "set_plugin_editor_parameters") {
        current = { ...current, revision: current.revision + 1, parameters: current.parameters.map(p => ({ ...p, value: args.parameters[p.id] })) };
        return current;
      }
      return null;
    });
    await renderPage();
    const click = async (selector: string, i = 0) => act(async () => { container.querySelectorAll<HTMLButtonElement>(selector)[i].click(); });
    const menu = ".setting-popup > button";
    await click(".setting-name");
    expect(container.querySelector<HTMLButtonElement>(menu)?.disabled).toBe(true);
    await click(menu, 1);
    await act(async () => { setNativeInputValue(container.querySelector<HTMLInputElement>("input[name=name]")!, "Desk"); });
    await click("input[name=partner]");
    await click("form button", 1);
    expect(saved[0]).toMatchObject({ name: "Desk", partner: false, values: { threshold: -18 } });
    await click(".setting-name");
    await click(menu, 2);
    expect(saved[1]).toMatchObject({ is_default: true, partner: false });
    await click(".setting-tools button", 1);
    expect(current.parameters[0].value).toBe(-20);
    await click(".setting-tools button", 3);
    await click(".setting-name");
    await click(menu, 3);
    expect(current.parameters[0].value).toBe(-18);
    await click(".setting-name");
    await click("details button");
    await click(".setting-tools button", 4);
    await click(".setting-name");
    await click(menu);
    expect(saved[2]).toMatchObject({ name: "Desk", replace: "builtin:0", partner: false, values: { threshold: -20 } });
  });

  it("compares, copies and traverses only acknowledged settings for this instance", async () => {
    let current = defaultState;
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "get_plugin_editor_state") return current;
      if (cmd === "set_plugin_editor_parameters") {
        current = { ...current, revision: current.revision + 1,
          parameters: current.parameters.map(p => ({ ...p, value: args.parameters[p.id] })) };
        return current;
      }
      return null;
    });
    await renderPage();
    const click = async (i: number) => {
      await act(async () => { container.querySelectorAll<HTMLButtonElement>(".setting-tools button")[i].click(); });
      return current.parameters[0].value;
    };
    expect(await click(3)).toBe(-18);
    expect(await click(1)).toBe(-20);
    expect(await click(4)).toBe(-18);
    expect(await click(2)).toBe(-20);
    expect(await click(2)).toBe(-18);
    expect(await click(5)).toBe(-20);
    expect(await click(6)).toBe(-18);
    expect(mockInvoke.mock.calls.filter(([cmd]) => cmd === "set_plugin_editor_parameters").map(([,args]) => args.baseRevision)).toEqual([1,2,3,4,5,6]);
  });

  it("opens the product bank sideways without mixing library settings into the factory choices", async () => {
    const current = { ...defaultState, plugin_id: { backend: "vst3", id: "test" } };
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "get_plugin_editor_state") return current;
      if (cmd === "plugin_editor_setting" && args.request.action === "list") return { presets: [
        { preset_id: "personal", name: "Desk", source: "library" },
        { preset_id: "factory", name: "Glass", source: "nks", bank: ["Keys", "Soft"] },
      ] };
      return { outcome: "committed", revision: current.revision };
    });
    await renderPage();
    await act(async () => { container.querySelector<HTMLButtonElement>(".setting-name")!.click(); });
    const bank = container.querySelector("summary")!;
    expect(bank.textContent).toBe("Keys / Soft");
    await act(async () => { bank.click(); });
    const choices = container.querySelectorAll<HTMLButtonElement>("details[open] button");
    expect(Array.from(choices, choice => choice.textContent)).toEqual(["Glass"]);
    await act(async () => { choices[0].click(); });
    expect(mockInvoke).toHaveBeenCalledWith("plugin_editor_setting", {
      instanceId: "inst-123", baseRevision: 1, request: { action: "load", preset_id: "factory" },
    });
    expect(container.querySelector(".setting-name")?.textContent).toContain("Glass");
  });

  it.each(["au", "vst3"])("uses the scoped %s library, not the vendor's projected defaults", async backend => {
    const current = { ...defaultState, plugin_id: { backend, id: "test" } };
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "get_plugin_editor_state") return current;
      if (cmd === "plugin_editor_setting" && args.request.action === "list") return {
        presets: [{ preset_id: "opaque-id", name: "Glass", source: "library" }] };
      if (cmd === "plugin_editor_setting") return { outcome: "committed" };
      return null;
    });
    await renderPage();
    expect(container.querySelector<HTMLButtonElement>(".device-frame-power")?.disabled).toBe(false);
    expect(container.querySelectorAll<HTMLButtonElement>(".setting-tools button")[3].disabled).toBe(true);
    await act(async () => { container.querySelector<HTMLButtonElement>(".setting-name")!.click(); });
    expect(container.querySelector("details button")?.textContent).toBe("Glass");
    await act(async () => { container.querySelector<HTMLButtonElement>("details button")!.click(); });
    expect(mockInvoke).toHaveBeenCalledWith("plugin_editor_setting", { instanceId: "inst-123", baseRevision: 1, request: {action: "load", preset_id: "opaque-id"} });
    expect(mockInvoke.mock.calls.some(([cmd]) => cmd === "set_plugin_editor_parameters")).toBe(false);
  });

  it("switches built-in power through a revision-fenced instance edit and follows external undo", async () => {
    let state = { ...defaultState, name: "Float Synth", plugin_id: { ...defaultState.plugin_id, id: "float.synth" } };
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "get_plugin_editor_state") return state;
      if (cmd === "set_plugin_editor_enabled") {
        state = { ...state, enabled: args.enabled, revision: state.revision + 1 };
        return state;
      }
      return null;
    });
    await renderPage();
    const power = container.querySelector<HTMLButtonElement>("button.device-frame-power");
    expect(power?.getAttribute("aria-pressed")).toBe("true");
    await act(async () => { power!.click(); });
    expect(mockInvoke).toHaveBeenCalledWith("set_plugin_editor_enabled", {
      instanceId: "inst-123", enabled: false, baseRevision: 1,
    });
    expect(power?.getAttribute("aria-pressed")).toBe("false");
    expect(container.querySelector(".device-frame-bypass-badge")).toBeNull();
    state = { ...state, enabled: true, revision: 3 };
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(power?.getAttribute("aria-pressed")).toBe("true");
  });

  it("retains loaded controls when conditional polling returns unchanged", async () => {
    let calls = 0;
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") return ++calls === 1 ? { ...defaultState, graph_generation: 7 } : null;
      return null;
    });
    await renderPage();
    await act(async () => { await vi.advanceTimersByTimeAsync(600); });
    expect(container.textContent).not.toContain("Plugin Not Found");
    expect(mockInvoke).toHaveBeenCalledWith("get_plugin_editor_state", { instanceId: "inst-123", knownRevision: 1, knownGeneration: 7 });
    expect(container.querySelectorAll("input.knob").length).toBeGreaterThan(0);
  });

  it("bounds large foreign parameter lists and searches across all pages", async () => {
    const parameters = Array.from({ length: 2000 }, (_, index) => ({ id: `vst3:${index}`, name: `Control ${index}`, unit: "normalized", minimum: 0, maximum: 1, default_value: 0, value: 0 }));
    mockInvoke.mockImplementation(async (cmd) => cmd === "get_plugin_editor_state" ? { ...defaultState, plugin_id: { backend: "vst3", id: "Massive" }, parameters } : null);
    await renderPage();
    expect(container.querySelectorAll("input.knob")).toHaveLength(48);
    const search = container.querySelector(".plugin-editor-search-input") as HTMLInputElement;
    await act(async () => { setNativeInputValue(search, "Control 1999"); });
    expect(container.querySelectorAll("input.knob")).toHaveLength(1);
    expect(container.textContent).toContain("Control 1999");
    for (const value of [0, 1]) expect(computeParamStepAndFormat({ ...parameters[0], default_value: value }).step).toBe(0.01);
  });

  it("renders plugin editor state with parameters on initial load", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return defaultState;
      }
      return null;
    });

    await renderPage();

    expect(mockInvoke).toHaveBeenCalledWith(
      "get_plugin_editor_state",
      expect.objectContaining({ instanceId: "inst-123" }),
    );

    expect(container.querySelector(".settings-bar")?.getAttribute("aria-label")).toBe("Float Compressor");
    expect(container.textContent).not.toContain("Built-in");
    expect(container.textContent).not.toContain("Enabled");
    // Implementation-only revision badge must be removed
    expect(container.textContent).not.toContain("rev 1");
    expect(container.textContent).toContain("Threshold");
    expect(container.textContent).toContain("Ratio");
  });

  it("performs sequential 500ms polling and updates state on newer revisions", async () => {
    let currentRev = 1;
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return {
          ...defaultState,
          revision: currentRev,
          media_slots: [],
          parameters: [
            { ...defaultState.parameters[0], value: currentRev === 1 ? -18 : -24 },
            defaultState.parameters[1],
          ],
        };
      }
      return null;
    });

    await renderPage();
    const thresholdInput = container.querySelectorAll("input.knob")[0] as HTMLInputElement;
    expect(thresholdInput.value).toBe("-18");

    // Advance by 500ms to trigger next sequential poll
    currentRev = 2;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    const updatedInput = container.querySelectorAll("input.knob")[0] as HTMLInputElement;
    expect(updatedInput.value).toBe("-24");
  });

  it("ignores older revisions from out-of-order poll responses", async () => {
    let pollCount = 0;
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        pollCount++;
        if (pollCount === 1) {
          return {
            ...defaultState,
            revision: 5,
            media_slots: [],
            parameters: [
              { ...defaultState.parameters[0], value: -10 },
              defaultState.parameters[1],
            ],
          };
        }
        // Subsequent poll returns an older revision 3 with value -40
        return {
          ...defaultState,
          revision: 3,
          media_slots: [],
          parameters: [
            { ...defaultState.parameters[0], value: -40 },
            defaultState.parameters[1],
          ],
        };
      }
      return null;
    });

    await renderPage();
    const thresholdInput = container.querySelectorAll("input.knob")[0] as HTMLInputElement;
    expect(thresholdInput.value).toBe("-10");

    // Advance 500ms
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    // Should still retain revision 5 value (-10)
    expect(thresholdInput.value).toBe("-10");
  });

  it("commits parameter change with baseRevision and updates state", async () => {
    mockInvoke.mockImplementation(async (cmd, args: any) => {
      if (cmd === "get_plugin_editor_state") {
        return defaultState;
      }
      if (cmd === "set_plugin_editor_parameter") {
        expect(args.instanceId).toBe("inst-123");
        expect(args.paramId).toBe("threshold");
        expect(args.value).toBe(-30);
        expect(args.baseRevision).toBe(1);
        return {
          ...defaultState,
          revision: 2,
          media_slots: [],
          parameters: [
            { ...defaultState.parameters[0], value: -30 },
            defaultState.parameters[1],
          ],
        };
      }
      return null;
    });

    await renderPage();

    // Trigger commit via input element in Knob
    const inputs = container.querySelectorAll("input.knob");
    expect(inputs.length).toBe(2);

    const thresholdInput = inputs[0] as HTMLInputElement;

    await act(async () => {
      // Simulate changing and committing the value
      setNativeInputValue(thresholdInput, "-30");
      dispatchPointerUp(thresholdInput);
    });

    expect(mockInvoke).toHaveBeenCalledWith(
      "set_plugin_editor_parameter",
      expect.objectContaining({
        instanceId: "inst-123",
        paramId: "threshold",
        value: -30,
        baseRevision: 1,
      }),
    );

    expect(thresholdInput.value).toBe("-30");
  });

  it("protects in-flight parameter commit from being overwritten by concurrent background poll", async () => {
    let resolveSetParam: (value: any) => void;
    const setParamPromise = new Promise((resolve) => {
      resolveSetParam = resolve;
    });

    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return defaultState;
      }
      if (cmd === "set_plugin_editor_parameter") {
        return setParamPromise;
      }
      return null;
    });

    await renderPage();

    const thresholdInput = container.querySelectorAll("input.knob")[0] as HTMLInputElement;

    // Start commit (in flight)
    act(() => {
      setNativeInputValue(thresholdInput, "-35");
      dispatchPointerUp(thresholdInput);
    });

    // While commit is in flight, timer fires and background poll resolves with an old state
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return {
          ...defaultState,
          revision: 1, // older or equal
        };
      }
      return null;
    });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    // Now resolve the commit
    await act(async () => {
      resolveSetParam!({
        ...defaultState,
        revision: 2,
        media_slots: [],
        parameters: [
          { ...defaultState.parameters[0], value: -35 },
          defaultState.parameters[1],
        ],
      });
    });

    expect(thresholdInput.value).toBe("-35");
  });

  it("shows error banner and triggers visible rollback on parameter commit rejection", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return defaultState;
      }
      if (cmd === "set_plugin_editor_parameter") {
        throw new Error("Parameter out of bounds");
      }
      return null;
    });

    await renderPage();

    const thresholdInput = container.querySelectorAll("input.knob")[0] as HTMLInputElement;

    await act(async () => {
      setNativeInputValue(thresholdInput, "-50");
      dispatchPointerUp(thresholdInput);
    });

    expect(container.textContent).toContain("Failed to update parameter");
    expect(container.textContent).toContain("Parameter out of bounds");
  });

  it("stops polling and renders closed state when plugin instance is not found", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        throw new Error("plugin instance not found in project");
      }
      return null;
    });

    await renderPage();

    expect(container.textContent).toContain("Plugin Not Found");
    expect(container.textContent).toContain("Close Window");

    // Advance 1000ms, should not make any further poll calls
    const callCountBefore = mockInvoke.mock.calls.length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1000);
    });
    expect(mockInvoke.mock.calls.length).toBe(callCountBefore);
  });

  it("does not close state on generic transport failures (404/network), retrying on next poll", async () => {
    let callCount = 0;
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        callCount++;
        if (callCount === 1) {
          return defaultState;
        }
        if (callCount === 2) {
          throw new Error("generic 404 not found or network error");
        }
        return {
          ...defaultState,
          revision: 2,
          media_slots: [],
          parameters: [
            { ...defaultState.parameters[0], value: -25 },
            defaultState.parameters[1],
          ],
        };
      }
      return null;
    });

    await renderPage();
    const thresholdInput = container.querySelectorAll("input.knob")[0] as HTMLInputElement;
    expect(thresholdInput.value).toBe("-18");

    // Advance 500ms -> second poll fails with 404
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    // Must NOT have transitioned to closed UI
    expect(container.textContent).not.toContain("Plugin Not Found");
    expect(container.querySelector(".settings-bar")?.getAttribute("aria-label")).toBe("Float Compressor");

    // Advance another 500ms -> 3rd poll recovers
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    expect(thresholdInput.value).toBe("-25");
  });

  it("does not render a custom close button in the detached window header", async () => {
    mockInvoke.mockImplementation(async (cmd) => (cmd === "get_plugin_editor_state" ? defaultState : null));

    await renderPage();

    expect(container.querySelector(".plugin-editor-header-close-btn")).toBeNull();
    expect(container.querySelector(".plugin-editor-header")).toBeTruthy();
  });

  it("renders Float Synth using SynthDevice with waveform radio choices and localized labels", async () => {
    const synthState: PluginEditorState = {
      instance_id: "synth-456",
      name: "float.synth",
      plugin_id: {
        backend: "builtin",
        id: "float.synth",
      },
      enabled: true,
      revision: 1,
      sample_rate: 48_000,
      media_slots: [],
      parameters: [
        {
          id: "waveform",
          name: "Waveform",
          unit: "choice",
          minimum: 0,
          maximum: 3,
          default_value: 2,
          value: 0, // Sine
        },
        {
          id: "attack_ms",
          name: "attack_ms",
          unit: "ms",
          minimum: 0.1,
          maximum: 5000,
          default_value: 10,
          value: 25,
        },
      ],
    };

    mockInvoke.mockImplementation(async (cmd, args: any) => {
      if (cmd === "get_plugin_editor_state") {
        return synthState;
      }
      if (cmd === "set_plugin_editor_parameter") {
        return {
          ...synthState,
          revision: 2,
          media_slots: [],
          parameters: synthState.parameters.map((p) =>
            p.id === args.paramId ? { ...p, value: args.value } : p,
          ),
        };
      }
      return null;
    });

    await renderPage("synth-456");

    // Plugin name localized (Float Synth / フロートシンセ)
    expect(container.querySelector(".settings-bar")?.getAttribute("aria-label")).toBe("Float Synth");

    // Waveform radio group should be rendered with Sine, Triangle, Saw, Square
    const waveRadios = container.querySelectorAll(".synth-waveforms button[role='radio']");
    expect(waveRadios.length).toBe(4);

    // Initial is Sine (0)
    expect(waveRadios[0]?.getAttribute("aria-checked")).toBe("true");

    // Click Triangle (1)
    await act(async () => {
      (waveRadios[1] as HTMLButtonElement).click();
    });

    expect(mockInvoke).toHaveBeenCalledWith(
      "set_plugin_editor_parameter",
      expect.objectContaining({
        instanceId: "synth-456",
        paramId: "waveform",
        value: 1,
      }),
    );

    // Param label Attack instead of attack_ms
    expect(container.textContent).toContain("Attack");
    // "choice" or "normalized" unit should NOT be displayed
    expect(container.textContent).not.toContain("choice");
    expect(container.textContent).not.toContain("normalized");

    await openSettings();
    expect(container.querySelector(".synth-presets")).not.toBeNull();
  });

  it("applies Float Synth preset atomically in exact ONE invocation via set_plugin_editor_parameters", async () => {
    const synthState: PluginEditorState = {
      instance_id: "synth-456",
      name: "float.synth",
      plugin_id: {
        backend: "builtin",
        id: "float.synth",
      },
      enabled: true,
      revision: 3,
      sample_rate: 48_000,
      media_slots: [],
      parameters: [
        {
          id: "waveform",
          name: "waveform",
          unit: "choice",
          minimum: 0,
          maximum: 3,
          default_value: 0,
          value: 0,
        },
        {
          id: "attack_ms",
          name: "attack_ms",
          unit: "ms",
          minimum: 1,
          maximum: 2000,
          default_value: 10,
          value: 10,
        },
        {
          id: "decay_ms",
          name: "decay_ms",
          unit: "ms",
          minimum: 1,
          maximum: 5000,
          default_value: 100,
          value: 100,
        },
        {
          id: "sustain",
          name: "sustain",
          unit: "normalized",
          minimum: 0,
          maximum: 1,
          default_value: 0.8,
          value: 0.8,
        },
        {
          id: "release_ms",
          name: "release_ms",
          unit: "ms",
          minimum: 1,
          maximum: 5000,
          default_value: 200,
          value: 200,
        },
        {
          id: "cutoff_hz",
          name: "cutoff_hz",
          unit: "Hz",
          minimum: 20,
          maximum: 20000,
          default_value: 2000,
          value: 2000,
        },
        {
          id: "resonance",
          name: "resonance",
          unit: "normalized",
          minimum: 0,
          maximum: 1,
          default_value: 0.2,
          value: 0.2,
        },
      ],
    };

    const targetPreset = SYNTH_PRESETS[1];

    mockInvoke.mockImplementation(async (cmd, args: any) => {
      if (cmd === "get_plugin_editor_state") {
        return synthState;
      }
      if (cmd === "set_plugin_editor_parameters") {
        expect(args.instanceId).toBe("synth-456");
        expect(args.parameters).toEqual(targetPreset.values);
        expect(args.baseRevision).toBe(3);
        const presetValues: Record<string, number> = targetPreset.values;
        return {
          ...synthState,
          revision: 4,
          media_slots: [],
          parameters: synthState.parameters.map((p) =>
            p.id in presetValues ? { ...p, value: presetValues[p.id] } : p,
          ),
        };
      }
      return null;
    });

    await renderPage("synth-456");

    await openSettings();
    const presetButtons = container.querySelectorAll(".synth-presets button");
    expect(presetButtons.length).toBe(SYNTH_PRESETS.length);

    await act(async () => {
      (presetButtons[1] as HTMLButtonElement).click();
    });

    // Exact ONE invocation of set_plugin_editor_parameters with all preset values and baseRevision
    expect(mockInvoke).toHaveBeenCalledWith(
      "set_plugin_editor_parameters",
      expect.objectContaining({
        instanceId: "synth-456",
        parameters: targetPreset.values,
        baseRevision: 3,
      }),
    );
    const presetCalls = mockInvoke.mock.calls.filter(([cmd]) => cmd === "set_plugin_editor_parameters");
    expect(presetCalls.length).toBe(1);

    // Absolutely NO sequential calls to set_plugin_editor_parameter
    const sequentialCalls = mockInvoke.mock.calls.filter(([cmd]) => cmd === "set_plugin_editor_parameter");
    expect(sequentialCalls.length).toBe(0);

    // No error banner
    expect(container.querySelector(".plugin-editor-error-banner")).toBeNull();
  });

  it("handles set_plugin_editor_parameters rejection: preserves values and shows localized rollback error", async () => {
    const synthState: PluginEditorState = {
      instance_id: "synth-456",
      name: "float.synth",
      plugin_id: {
        backend: "builtin",
        id: "float.synth",
      },
      enabled: true,
      revision: 3,
      sample_rate: 48_000,
      media_slots: [],
      parameters: [
        {
          id: "waveform",
          name: "waveform",
          unit: "choice",
          minimum: 0,
          maximum: 3,
          default_value: 0,
          value: 0,
        },
        {
          id: "attack_ms",
          name: "attack_ms",
          unit: "ms",
          minimum: 1,
          maximum: 2000,
          default_value: 10,
          value: 10,
        },
      ],
    };

    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return synthState;
      }
      if (cmd === "set_plugin_editor_parameters") {
        throw new Error("stale revision");
      }
      return null;
    });

    await renderPage("synth-456");

    await openSettings();
    const presetButtons = container.querySelectorAll(".synth-presets button");
    expect(presetButtons.length).toBe(SYNTH_PRESETS.length);

    await act(async () => {
      (presetButtons[0] as HTMLButtonElement).click();
    });

    // Error banner must be displayed with localized message
    const banner = container.querySelector(".plugin-editor-error-banner");
    expect(banner).not.toBeNull();
    expect(banner?.textContent).toContain("Failed to update parameter. Reverted to previous value");
    expect(banner?.textContent).toContain("stale revision");

    // Values remain unchanged (waveform is still Sine / 0)
    const waveRadios = container.querySelectorAll(".synth-waveforms button[role='radio']");
    expect(waveRadios[0]?.getAttribute("aria-checked")).toBe("true");
  });

  it("does not treat external plugin named float.synth or with waveform parameter as builtin", async () => {
    const externalSynthState: PluginEditorState = {
      instance_id: "vst-fake-synth",
      name: "float.synth", // External plugin coincidentally named float.synth
      plugin_id: {
        backend: "vst3",
        id: "vst3:Vendor.float.synth",
      },
      enabled: true,
      revision: 1,
      sample_rate: 48_000,
      media_slots: [],
      parameters: [
        {
          id: "waveform",
          name: "waveform",
          unit: "none",
          minimum: 0,
          maximum: 10,
          default_value: 0,
          value: 2,
        },
      ],
    };

    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return externalSynthState;
      }
      return null;
    });

    await renderPage("vst-fake-synth");

    // No redundant format chip
    expect(container.querySelector(".plugin-editor-backend-badge")).toBeNull();

    // Must NOT render SynthDevice waveform radio buttons
    expect(container.querySelectorAll(".synth-waveforms button[role='radio']").length).toBe(0);

    // Must render standard EffectParamSlider knob
    expect(container.querySelectorAll("input.knob").length).toBe(1);
  });

  it("shows the normalized value domain in generic plugin view", async () => {
    const genericState: PluginEditorState = {
      instance_id: "generic-1",
      name: "Custom VST3",
      plugin_id: {
        backend: "vst3",
        id: "vst3:Vendor.Custom",
      },
      enabled: true,
      revision: 1,
      sample_rate: 48_000,
      media_slots: [],
      parameters: [
        {
          id: "mix",
          name: "Dry/Wet",
          unit: "normalized",
          minimum: 0,
          maximum: 1,
          default_value: 0.5,
          value: 0.8,
        },
      ],
    };

    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return genericState;
      }
      return null;
    });

    await renderPage("generic-1");

    expect(container.querySelector(".settings-bar")?.getAttribute("aria-label")).toBe("Custom VST3");
    expect(container.querySelector(".plugin-editor-backend-badge")).toBeNull();
    expect(container.textContent).not.toContain("normalized");
    expect(container.querySelector(".plugin-editor-param-unit")?.textContent).toBe("0–1");
    // External plugin fallback banner
    expect(container.querySelector(".plugin-editor-fallback-banner")).toBeNull();
  });

  it("keeps VST3 fallback controls live without a second editor button or auto-launch loop", async () => {
    let enabled = true;
    mockInvoke.mockImplementation(async (cmd) => {
      const state = { ...defaultState, plugin_id: { backend: "vst3", id: "test" }, enabled };
      if (cmd === "get_plugin_editor_state") return state;
      if (cmd === "set_plugin_editor_enabled") {
        enabled = false;
        return { ...state, enabled, revision: state.revision + 1 };
      }
      if (cmd === "plugin_editor_setting") return { presets: [{ name: "Clean", source: "library", preset_id: "one" }] };
      return null;
    });
    await renderPage();
    expect(container.querySelector(".vendor-editor")).toBeNull();
    expect(container.querySelector(".plugin-editor-param-unit")).not.toBeNull();
    await act(async () => container.querySelector<HTMLButtonElement>(".device-frame-power")!.click());
    expect(container.querySelector(".device-frame-power")?.getAttribute("aria-pressed")).toBe("false");
    await act(async () => container.querySelector<HTMLButtonElement>(".setting-name")!.click());
    expect(container.querySelector(".setting-popup")?.textContent).toContain("Clean");
    expect(mockInvoke).not.toHaveBeenCalledWith("open_plugin_editor", expect.anything());
  });

  it("requests the same AU processor and retains generic controls on fallback", async () => {
    const backend = "au";
    let kind = "generic";
    mockInvoke.mockImplementation(async cmd => {
      if (cmd === "get_plugin_editor_state") return { ...defaultState, plugin_id: { backend, id: "test" } };
      if (cmd === "open_plugin_editor") return { kind };
      return null;
    });
    await renderPage();
    const vendor = container.querySelector<HTMLButtonElement>(".vendor-editor")!;
    await act(async () => vendor.click());
    expect(mockInvoke).toHaveBeenCalledWith("open_plugin_editor", { instanceId: "inst-123" });
    expect(container.querySelector(".setting-error")).not.toBeNull();
    expect(container.querySelector(".plugin-editor-param-unit")).not.toBeNull();
    kind = "native";
    await act(async () => vendor.click());
    expect(container.querySelector(".setting-error")).toBeNull();
  });

  it("uses honest ordinal labels only when an external provider lacks a readable parameter name", async () => {
    const genericState: PluginEditorState = {
      ...defaultState,
      name: "Generic Plugin",
      plugin_id: { backend: "vst3", id: "vst3:unknown" },
      parameters: [
        {
          ...defaultState.parameters[0],
          id: "opaque-a",
          name: "#000 (00000000-0000-0000-0000-000000000000)",
        },
        { ...defaultState.parameters[0], id: "opaque-b", name: "opaque-b" },
        { ...defaultState.parameters[0], id: "cutoff", name: "Cutoff" },
      ],
    };
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") return genericState;
      return null;
    });

    await renderPage("generic-names");

    const labels = [...container.querySelectorAll(".parameter-knob > span")]
      .map((element) => element.textContent);
    expect(labels).toEqual(["Parameter 1", "Parameter 2", "Cutoff"]);
    expect(container.textContent).not.toContain("#000");
    expect(container.textContent).not.toContain("opaque-b");
  });

  describe("Helper functions", () => {
    it("isExactPluginNotFoundError matches only exact not found messages", () => {
      expect(isExactPluginNotFoundError(new Error("plugin instance not found"))).toBe(true);
      expect(isExactPluginNotFoundError(new Error("instance not found in registry"))).toBe(true);
      expect(isExactPluginNotFoundError(new Error("is not present in session"))).toBe(true);
      expect(isExactPluginNotFoundError(new Error("not found in project"))).toBe(true);

      expect(isExactPluginNotFoundError(new Error("404 Not Found"))).toBe(false);
      expect(isExactPluginNotFoundError(new Error("network connection failed"))).toBe(false);
      expect(isExactPluginNotFoundError(new Error("transport closed"))).toBe(false);
      expect(isExactPluginNotFoundError(null)).toBe(false);
    });

    it("getBackendLabel returns clean backend labels", () => {
      const mockT = (key: any) => key;
      expect(getBackendLabel("builtin", mockT)).toBe("Built-in");
      expect(getBackendLabel("built_in", mockT)).toBe("Built-in");
      expect(getBackendLabel("vst3", mockT)).toBe("VST3");
      expect(getBackendLabel("au", mockT)).toBe("AU");
      expect(getBackendLabel("clap", mockT)).toBe("CLAP");
    });

    it("formatPluginIdName formats vst3 paths and AU codes cleanly", () => {
      expect(formatPluginIdName("vst3", "/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3")).toBe("Kontakt 8");
      expect(formatPluginIdName("vst3", "Kontakt 8.vst3")).toBe("Kontakt 8");
      expect(formatPluginIdName("vst3", "C:\\Program Files\\Common Files\\VST3\\FabFilter Pro-Q 3.vst3")).toBe("FabFilter Pro-Q 3");
      expect(formatPluginIdName("au", "aumu:NiK8:-NI-")).toBe("AU: NiK8");
      expect(formatPluginIdName("au", "aufx:dly1:appl")).toBe("AU: dly1");
      expect(formatPluginIdName("clap", "org.example.synth")).toBe("org.example.synth");
    });

    it("cleanParamName removes trailing UUID and cleans up param names", () => {
      expect(cleanParamName("Master Volume (4c82c611-e637-4d6c-843e-a6a3bfae6bb1)")).toBe("Master Volume");
      expect(cleanParamName("#000 (00000000-0000-0000-0000-000000000000)")).toBe("#000");
      expect(cleanParamName("Cutoff")).toBe("Cutoff");
      expect(cleanParamName("")).toBe("");
    });

    it("numbers raw provider indices and identifier-only labels without changing semantic labels", () => {
      const ordinalT = (key: string, vars?: Record<string, string | number>) =>
        `${key}:${vars?.number ?? ""}`;
      expect(getParamDisplayName(
        "vst3", "plugin", "internal-id", "#000", ordinalT, 9,
      )).toBe("pluginEditor.parameterNumber:1");
      expect(getParamDisplayName(
        "au", "plugin", "internal-id", "internal-id", ordinalT, 4,
      )).toBe("pluginEditor.parameterNumber:4");
      expect(getParamDisplayName(
        "clap", "plugin", "internal-id", "Resonance", ordinalT, 4,
      )).toBe("Resonance");
    });

    it("getPluginDisplayName and getParamDisplayName require exact backend builtin", () => {
      const mockT = (key: any) => `loc:${key}`;

      // Builtin synth
      expect(getPluginDisplayName("builtin", "float.synth", "float.synth", mockT)).toBe("loc:synth.title");
      expect(getPluginDisplayName("builtin", "builtin:float.synth", "Synth", mockT)).toBe("loc:synth.title");

      // External plugin with path or AU code formatted properly
      expect(getPluginDisplayName("vst3", "/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3", "/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3", mockT)).toBe("Kontakt 8");
      expect(getPluginDisplayName("vst3", "Kontakt 8.vst3", "Kontakt 8.vst3", mockT)).toBe("Kontakt 8");
      expect(getPluginDisplayName("au", "aumu:NiK8:-NI-", "aumu:NiK8:-NI-", mockT)).toBe("AU: NiK8");
      expect(getPluginDisplayName("vst3", "vst3:Vendor.float.synth", "My Synth", mockT)).toBe("My Synth");

      // Param name mapping requires builtin and cleans UUID for others
      expect(getParamDisplayName("builtin", "float.synth", "attack_ms", "Attack Ms", mockT)).toBe("loc:synth.attack");
      expect(getParamDisplayName("vst3", "float.synth", "attack_ms", "Attack Ms (4c82c611-e637-4d6c-843e-a6a3bfae6bb1)", mockT)).toBe("Attack Ms");
    });

    it("sanitizeUnit filters internal representation units", () => {
      expect(sanitizeUnit("normalized")).toBe("0–1");
      expect(sanitizeUnit("choice")).toBeNull();
      expect(sanitizeUnit("numeric")).toBeNull();
      expect(sanitizeUnit("dB")).toBe("dB");
      expect(sanitizeUnit("Hz")).toBe("Hz");
      expect(sanitizeUnit("ms")).toBe("ms");
      expect(sanitizeUnit(null)).toBeNull();
    });

    it("computeParamStepAndFormat calculates intelligent step and formats for various parameter types", () => {
      // Frequency parameter
      const freq = computeParamStepAndFormat({
        id: "freq",
        name: "Frequency",
        unit: "Hz",
        minimum: 20,
        maximum: 20000,
        default_value: 1000,
        value: 1500,
      });
      expect(freq.step).toBe(1);
      expect(freq.format?.(1500)).toBe("1.50 kHz");
      expect(freq.format?.(50)).toBe("50 Hz");

      // Milliseconds parameter
      const ms = computeParamStepAndFormat({
        id: "decay",
        name: "Decay",
        unit: "ms",
        minimum: 1,
        maximum: 5000,
        default_value: 200,
        value: 200,
      });
      expect(ms.step).toBe(1);
      expect(ms.format?.(250)).toBe("250 ms");
      expect(ms.format?.(1500)).toBe("1.50 s");

      // dB parameter
      const db = computeParamStepAndFormat({
        id: "gain",
        name: "Gain",
        unit: "dB",
        minimum: -24,
        maximum: 24,
        default_value: 0,
        value: 3.5,
      });
      expect(db.step).toBe(0.1);
      expect(db.format?.(3.5)).toBe("+3.5 dB");
      expect(db.format?.(-6)).toBe("-6.0 dB");

      // Ratio parameter
      const ratio = computeParamStepAndFormat({
        id: "ratio",
        name: "Ratio",
        unit: ":1",
        minimum: 1,
        maximum: 20,
        default_value: 4,
        value: 4,
      });
      expect(ratio.step).toBe(0.1);
      expect(ratio.format?.(4)).toBe("4.0:1");
      expect(ratio.format?.(12)).toBe("12:1");

      // Percentage / normalized parameter
      const norm = computeParamStepAndFormat({
        id: "mix",
        name: "Mix",
        unit: "normalized",
        minimum: 0,
        maximum: 1,
        default_value: 0.5,
        value: 0.75,
      });
      expect(norm.step).toBe(0.01);
      expect(norm.format?.(0.75)).toBe("75%");

      // Discrete choice integer parameter
      const choice = computeParamStepAndFormat({
        id: "mode",
        name: "Filter Mode",
        unit: "choice",
        minimum: 0,
        maximum: 3,
        default_value: 0,
        value: 1,
      });
      expect(choice.step).toBe(1);
      expect(choice.format?.(2)).toBe("2");
    });
  });

  it("handles initial load failure gracefully: shows retry UI and does NOT claim plugin not found", async () => {
    let callCount = 0;
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        callCount++;
        if (callCount === 1) {
          throw new Error("sandbox worker initializing");
        }
        return defaultState;
      }
      return null;
    });

    await renderPage();

    // Must NOT claim "Plugin Not Found" or "This plugin instance has been removed or closed"
    expect(container.textContent).not.toContain("Plugin Not Found");
    expect(container.textContent).not.toContain("This plugin instance has been removed or closed");

    // Must show failure notice and Retry button
    expect(container.textContent).toContain("Failed to open plugin editor");
    expect(container.textContent).toContain("sandbox worker initializing");
    const retryBtn = container.querySelector(".plugin-editor-retry-btn") as HTMLButtonElement;
    expect(retryBtn).toBeTruthy();

    // Clicking Retry immediately re-triggers poll and recovers
    await act(async () => {
      retryBtn.click();
    });

    expect(container.querySelector(".settings-bar")?.getAttribute("aria-label")).toBe("Float Compressor");
    expect(container.textContent).not.toContain("Failed to open plugin editor");
  });

  it("provides search filtering for external plugins with more than 6 parameters", async () => {
    const multiParamState: PluginEditorState = {
      instance_id: "ext-multi",
      name: "Complex VST3",
      plugin_id: { backend: "vst3", id: "vst3:Vendor.Complex" },
      enabled: true,
      revision: 1,
      sample_rate: 48_000,
      media_slots: [],
      parameters: [
        { id: "cutoff", name: "Filter Cutoff", unit: "Hz", minimum: 20, maximum: 20000, default_value: 1000, value: 1000 },
        { id: "resonance", name: "Resonance", unit: "%", minimum: 0, maximum: 100, default_value: 20, value: 20 },
        { id: "drive", name: "Overdrive", unit: "dB", minimum: 0, maximum: 24, default_value: 0, value: 0 },
        { id: "attack", name: "Envelope Attack", unit: "ms", minimum: 1, maximum: 2000, default_value: 10, value: 10 },
        { id: "decay", name: "Envelope Decay", unit: "ms", minimum: 1, maximum: 5000, default_value: 100, value: 100 },
        { id: "sustain", name: "Envelope Sustain", unit: "normalized", minimum: 0, maximum: 1, default_value: 0.8, value: 0.8 },
        { id: "release", name: "Envelope Release", unit: "ms", minimum: 1, maximum: 5000, default_value: 200, value: 200 },
      ],
    };

    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") return multiParamState;
      return null;
    });

    await renderPage("ext-multi");

    // Search bar is rendered
    const searchInput = container.querySelector(".plugin-editor-search-input") as HTMLInputElement;
    expect(searchInput).toBeTruthy();
    expect(container.querySelectorAll(".plugin-editor-param-item").length).toBe(7);

    // Search for "cutoff"
    await act(async () => {
      setNativeInputValue(searchInput, "cutoff");
    });

    expect(container.querySelectorAll(".plugin-editor-param-item").length).toBe(1);
    expect(container.textContent).toContain("Filter Cutoff");
    expect(container.textContent).not.toContain("Envelope Attack");

    // Search for nonexistent param
    await act(async () => {
      setNativeInputValue(searchInput, "nonexistent");
    });

    expect(container.querySelectorAll(".plugin-editor-param-item").length).toBe(0);
    expect(container.textContent).toContain("No plugins match the current filters.");

    // Clear search
    const clearBtn = container.querySelector(".plugin-editor-search-clear") as HTMLButtonElement;
    expect(clearBtn).toBeTruthy();
    await act(async () => {
      clearBtn.click();
    });

    expect(container.querySelectorAll(".plugin-editor-param-item").length).toBe(7);
  });

  it("commits foreign parameter gestures without requesting unsupported preview", async () => {
    const extState: PluginEditorState = {
      instance_id: "ext-audition",
      name: "Analog Filter VST3",
      plugin_id: { backend: "vst3", id: "vst3:Vendor.Filter" },
      enabled: true,
      revision: 1,
      sample_rate: 48_000,
      media_slots: [],
      parameters: [
        { id: "cutoff", name: "Cutoff", unit: "Hz", minimum: 20, maximum: 20000, default_value: 1000, value: 1000 },
      ],
    };

    mockInvoke.mockImplementation(async (cmd, args: { instanceId: string; paramId: string }) => {
      if (cmd === "get_plugin_editor_state") return extState;
      if (cmd === "set_plugin_editor_parameter") return { ...extState, revision: 2 };
      if (cmd === "preview_plugin_editor_parameter") {
        expect(args.instanceId).toBe("ext-audition");
        expect(args.paramId).toBe("cutoff");
        return true;
      }
      return null;
    });

    await renderPage("ext-audition");

    const input = container.querySelector("input.knob") as HTMLInputElement;
    expect(input).toBeTruthy();

    await act(async () => {
      setNativeInputValue(input, "3500");
    });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(30);
    });

    expect(mockInvoke.mock.calls.some(([cmd]) => cmd === "preview_plugin_editor_parameter")).toBe(false);
    await act(async () => { dispatchPointerUp(input); });
    expect(mockInvoke).toHaveBeenCalledWith("set_plugin_editor_parameter", expect.objectContaining({ instanceId: "ext-audition", paramId: "cutoff", value: 3500 }));
  });

  it("numbers opaque parameters by their full-list ordinal across pagination", async () => {
    const parameters = Array.from({ length: 50 }, (_, index) => ({
      id: `p${index}`,
      name: `p${index}`,
      unit: "",
      minimum: 0,
      maximum: 1,
      default_value: 0,
      value: 0,
    }));
    const opaqueState: PluginEditorState = {
      ...defaultState,
      instance_id: "opaque-pages",
      name: "Opaque VST3",
      plugin_id: { backend: "vst3", id: "vst3:Vendor.Opaque" },
      parameters,
    };
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") return opaqueState;
      return null;
    });

    await renderPage("opaque-pages");

    const labels = () => [...container.querySelectorAll(".parameter-knob > span")].map((el) => el.textContent);
    expect(labels().slice(0, 3)).toEqual(["Parameter 1", "Parameter 2", "Parameter 3"]);
    expect(container.textContent).not.toContain("Parameter 49");

    const nav = container.querySelector("nav") as HTMLElement;
    const next = nav.querySelectorAll("button")[1] as HTMLButtonElement;
    await act(async () => {
      next.click();
    });
    expect(labels()).toEqual(["Parameter 49", "Parameter 50"]);
  });

  it("backs off meter polling while the editor window is hidden, but keeps state polling", async () => {
    const descriptor = Object.getOwnPropertyDescriptor(document, "visibilityState");
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    try {
      mockInvoke.mockImplementation(async (cmd) => {
        if (cmd === "get_plugin_editor_state") return defaultState;
        if (cmd === "get_plugin_editor_meters") return null;
        return null;
      });

      await renderPage();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1000);
      });

      const meterCalls = mockInvoke.mock.calls.filter(([cmd]) => cmd === "get_plugin_editor_meters");
      const stateCalls = mockInvoke.mock.calls.filter(([cmd]) => cmd === "get_plugin_editor_state");
      expect(meterCalls.length).toBe(0);
      // 500ms state polling still runs so reopening the window is never stale.
      expect(stateCalls.length).toBeGreaterThanOrEqual(2);
    } finally {
      if (descriptor) Object.defineProperty(document, "visibilityState", descriptor);
    }
  });
});