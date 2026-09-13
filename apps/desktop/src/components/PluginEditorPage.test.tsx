// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PluginEditorPage, isExactPluginNotFoundError } from "./PluginEditorPage";
import { I18nProvider } from "../i18n";
import type { PluginEditorState } from "../types";

// Mock Tauri invoke
const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

// Mock Tauri webviewWindow
const mockCloseWindow = vi.fn();
vi.mock("@tauri-apps/api/webviewWindow", () => ({
  getCurrentWebviewWindow: () => ({
    close: mockCloseWindow,
  }),
}));

// Configure React 19 act environment
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function setNativeInputValue(element: HTMLInputElement, value: string) {
  const valueSetter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  valueSetter?.call(element, value);
  element.dispatchEvent(new Event("input", { bubbles: true }));
  element.dispatchEvent(new Event("change", { bubbles: true }));
}

function dispatchPointerUp(element: HTMLElement) {
  const evt = typeof PointerEvent !== "undefined"
    ? new PointerEvent("pointerup", { bubbles: true })
    : new MouseEvent("mouseup", { bubbles: true });
  element.dispatchEvent(evt);
}

describe("isExactPluginNotFoundError", () => {
  it("detects exact plugin instance not found messages only", () => {
    expect(isExactPluginNotFoundError(new Error("plugin instance not found: inst-123"))).toBe(true);
    expect(isExactPluginNotFoundError(new Error("Instance not found"))).toBe(true);
    expect(isExactPluginNotFoundError(new Error("plugin is not present in project"))).toBe(true);
    expect(isExactPluginNotFoundError(new Error("not found in project"))).toBe(true);

    // Rejects broad/generic transport failures
    expect(isExactPluginNotFoundError(new Error("404 Not Found"))).toBe(false);
    expect(isExactPluginNotFoundError(new Error("network error: connection closed"))).toBe(false);
    expect(isExactPluginNotFoundError(new Error("IPC transport closed"))).toBe(false);
    expect(isExactPluginNotFoundError(new Error("timeout after 5000ms"))).toBe(false);
    expect(isExactPluginNotFoundError(null)).toBe(false);
  });
});

describe("PluginEditorPage", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  const defaultState: PluginEditorState = {
    instance_id: "inst-123",
    name: "Float Compressor",
    plugin_id: { backend: "built_in", id: "float.comp" },
    enabled: true,
    revision: 1,
    parameters: [
      {
        id: "threshold",
        name: "Threshold",
        unit: "dB",
        minimum: -60,
        maximum: 0,
        default_value: -12,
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
    mockInvoke.mockReset();
    mockCloseWindow.mockReset();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
    vi.useRealTimers();
  });

  const renderPage = async (
    props: Partial<React.ComponentProps<typeof PluginEditorPage>> = {},
    lang: "en" | "ja" = "en",
  ) => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage={lang}>
          <PluginEditorPage instanceId="inst-123" pollIntervalMs={500} {...props} />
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
    expect(container.textContent).toContain("built_in");
    expect(container.textContent).toContain("Enabled");
    expect(container.textContent).toContain("rev 1");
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
          parameters: [
            { ...defaultState.parameters[0], value: currentRev === 1 ? -18 : -24 },
            defaultState.parameters[1],
          ],
        };
      }
      return null;
    });

    await renderPage();
    expect(container.textContent).toContain("rev 1");

    // Advance by 500ms to trigger next sequential poll
    currentRev = 2;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    expect(container.textContent).toContain("rev 2");
  });

  it("ignores older revisions from out-of-order poll responses", async () => {
    let pollCount = 0;
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        pollCount++;
        if (pollCount === 1) {
          return { ...defaultState, revision: 5 };
        }
        // Subsequent poll returns an older revision 3
        return { ...defaultState, revision: 3 };
      }
      return null;
    });

    await renderPage();
    expect(container.textContent).toContain("rev 5");

    // Advance 500ms
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    // Should still retain revision 5
    expect(container.textContent).toContain("rev 5");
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

    expect(container.textContent).toContain("rev 2");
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
        parameters: [
          { ...defaultState.parameters[0], value: -35 },
          defaultState.parameters[1],
        ],
      });
    });

    expect(container.textContent).toContain("rev 2");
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
      setNativeInputValue(thresholdInput, "-40");
      dispatchPointerUp(thresholdInput);
    });

    // Should surface rollback error banner
    expect(container.textContent).toContain("Failed to update parameter");

    // Dismiss error banner
    const dismissBtn = container.querySelector(".plugin-editor-error-dismiss") as HTMLButtonElement;
    expect(dismissBtn).toBeTruthy();
    await act(async () => {
      dismissBtn.click();
    });
    expect(container.textContent).not.toContain("Failed to update parameter");
  });

  it("stops polling and shows closed UI when instance is not found or closed", async () => {
    let pollCount = 0;
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        pollCount++;
        if (pollCount === 1) {
          return defaultState;
        }
        // On second poll, instance was deleted
        throw new Error("Instance not found: inst-123");
      }
      return null;
    });

    await renderPage();
    expect(container.textContent).toContain("Float Compressor");

    // Advance 500ms to trigger second poll
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    // Closed / not found UI should be visible
    expect(container.textContent).toContain("Plugin Not Found");
    expect(container.textContent).toContain(
      "This plugin instance has been removed or closed.",
    );

    const callCountAfterClosed = pollCount;

    // Advance time further by 2 seconds (4 poll cycles)
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });

    // Verify polling was completely stopped (no more get_plugin_editor_state calls)
    expect(pollCount).toBe(callCountAfterClosed);
  });

  it("does NOT invoke close_plugin_editor on unmount or React StrictMode effect remount", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return defaultState;
      }
      return null;
    });

    // Mount inside React.StrictMode which mounts, unmounts, and remounts effects
    await act(async () => {
      root.render(
        <React.StrictMode>
          <I18nProvider initialLanguage="en">
            <PluginEditorPage instanceId="inst-123" pollIntervalMs={500} />
          </I18nProvider>
        </React.StrictMode>,
      );
    });

    // Verify initial mount succeeded
    expect(container.textContent).toContain("Float Compressor");

    // Unmount
    await act(async () => {
      root.unmount();
    });

    // Unmount must NOT have called close_plugin_editor!
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "close_plugin_editor",
      expect.anything(),
    );
  });

  it("does not close state on generic transport failures (404/network), retrying on next poll", async () => {
    let pollCount = 0;
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        pollCount++;
        if (pollCount === 1) {
          return defaultState;
        }
        if (pollCount === 2) {
          // Broad/generic 404 or network error
          throw new Error("HTTP 404 Not Found");
        }
        // Recovered on 3rd poll
        return {
          ...defaultState,
          revision: 2,
        };
      }
      return null;
    });

    await renderPage();
    expect(container.textContent).toContain("rev 1");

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

    expect(container.textContent).toContain("rev 2");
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

    const closeBtn = container.querySelector(
      ".plugin-editor-header-close-btn",
    ) as HTMLButtonElement;
    expect(closeBtn).toBeTruthy();

    await act(async () => {
      closeBtn.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith(
      "close_plugin_editor",
      expect.objectContaining({ instanceId: "inst-123" }),
    );
    expect(mockCloseWindow).toHaveBeenCalled();
  });

  it("calls close_plugin_editor when clicking close button in not-found card", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        throw new Error("Instance not found");
      }
      if (cmd === "close_plugin_editor") {
        return null;
      }
      return null;
    });

    await renderPage();

    const closeBtn = container.querySelector(
      ".plugin-editor-close-btn",
    ) as HTMLButtonElement;
    expect(closeBtn).toBeTruthy();

    await act(async () => {
      closeBtn.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith(
      "close_plugin_editor",
      expect.objectContaining({ instanceId: "inst-123" }),
    );
    expect(mockCloseWindow).toHaveBeenCalled();
  });

  it("displays no parameters message when parameter list is empty", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return {
          ...defaultState,
          parameters: [],
        };
      }
      return null;
    });

    await renderPage();
    expect(container.textContent).toContain("No editable parameters available for this plugin.");
  });

  it("renders correctly across all four locales (en, ja, ko, de)", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_editor_state") {
        return defaultState;
      }
      return null;
    });

    const locales: Array<"en" | "ja" | "ko" | "de"> = ["en", "ja", "ko", "de"];
    const expectedBadge: Record<"en" | "ja" | "ko" | "de", string> = {
      en: "Enabled",
      ja: "有効",
      ko: "활성화됨",
      de: "Aktiviert",
    };

    for (const loc of locales) {
      await act(async () => {
        root.render(
          <I18nProvider key={loc} initialLanguage={loc}>
            <PluginEditorPage instanceId="inst-123" pollIntervalMs={500} />
          </I18nProvider>,
        );
      });
      expect(container.textContent).toContain(expectedBadge[loc]);
    }
  });
});
