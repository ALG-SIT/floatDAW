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

    expect(container.textContent).toContain("Float Compressor");
    expect(container.textContent).toContain("Built-in");
    expect(container.textContent).toContain("Enabled");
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
    expect(container.textContent).toContain("Float Compressor");

    // Advance another 500ms -> 3rd poll recovers
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    expect(thresholdInput.value).toBe("-25");
  });

  it("calls close_plugin_editor when clicking close button in header", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return defaultState;
      }
      if (cmd === "close_plugin_editor") {
        return null;
      }
      return null;
    });

    await renderPage();

    const closeBtn = container.querySelector(".plugin-editor-header-close-btn") as HTMLButtonElement;
    expect(closeBtn).toBeTruthy();

    await act(async () => {
      closeBtn.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith("close_plugin_editor", {
      instanceId: "inst-123",
    });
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
    expect(container.textContent).toContain("Float Synth");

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

    // Detached editor renders preset buttons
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

    // Backend must be VST3
    expect(container.textContent).toContain("VST3");

    // Must NOT render SynthDevice waveform radio buttons
    expect(container.querySelectorAll(".synth-waveforms button[role='radio']").length).toBe(0);

    // Must render standard EffectParamSlider knob
    expect(container.querySelectorAll("input.knob").length).toBe(1);
  });

  it("does not display internal unit 'normalized' in generic plugin view", async () => {
    const genericState: PluginEditorState = {
      instance_id: "generic-1",
      name: "Custom VST3",
      plugin_id: {
        backend: "vst3",
        id: "vst3:Vendor.Custom",
      },
      enabled: true,
      revision: 1,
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

    expect(container.textContent).toContain("Custom VST3");
    expect(container.textContent).toContain("VST3");
    expect(container.textContent).not.toContain("normalized");
    // External plugin fallback banner
    expect(container.querySelector(".plugin-editor-fallback-banner")).not.toBeNull();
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
      expect(sanitizeUnit("normalized")).toBeNull();
      expect(sanitizeUnit("choice")).toBeNull();
      expect(sanitizeUnit("numeric")).toBeNull();
      expect(sanitizeUnit("dB")).toBe("dB");
      expect(sanitizeUnit("Hz")).toBe("Hz");
      expect(sanitizeUnit("ms")).toBe("ms");
      expect(sanitizeUnit(null)).toBeNull();
    });
  });
});
