// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PluginsSettingsSection } from "./PluginsSettingsSection";
import { I18nProvider } from "../i18n";
import type { PluginCatalogEntry, PluginCatalogSnapshot } from "../types";

// Configure React 19 act environment
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function setNativeInputValue(element: HTMLInputElement | HTMLSelectElement, value: string) {
  const prototype = element instanceof HTMLSelectElement ? window.HTMLSelectElement.prototype : window.HTMLInputElement.prototype;
  const valueSetter = Object.getOwnPropertyDescriptor(prototype, "value")?.set;
  valueSetter?.call(element, value);
  element.dispatchEvent(new Event("input", { bubbles: true }));
  element.dispatchEvent(new Event("change", { bubbles: true }));
}

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

describe("PluginsSettingsSection", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  const defaultCatalog: PluginCatalogSnapshot = {
    plugins: [
      {
        id: "vst3:FabFilter Pro-Q 3",
        backend: "vst3",
        support: "stable" as const,
        name: "Pro-Q 3",
        role: "effect",
        available: true,
        enabled: true,
        bundle_path: "/Library/Audio/Plug-Ins/VST3/Pro-Q 3.vst3",
      },
      {
        id: "clap:u-he Diva",
        backend: "clap",
        support: "experimental" as const,
        name: "Diva",
        role: "instrument",
        available: true,
        enabled: true,
        bundle_path: "/Library/Audio/Plug-Ins/CLAP/Diva.clap",
      },
      {
        id: "builtin:float.synth",
        backend: "builtin",
        support: "stable" as const,
        name: "Float Synth",
        role: "instrument",
        available: true,
        enabled: true,
        bundle_path: null,
      },
      {
        id: "au:BrokenSynth",
        backend: "au",
        support: "stable" as const,
        name: "Broken Synth",
        role: "instrument",
        available: false,
        enabled: false,
        bundle_path: "/Library/Audio/Plug-Ins/Components/Broken.component",
        availability_reason: "Component failed AU validation",
      },
    ],
    status: {
      phase: "ready",
      pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1,
      scan_id: 1,
      discovered: 4,
      stage: null,
      error: null,
    },
  };

  beforeEach(() => {
    vi.useFakeTimers();
    mockInvoke.mockReset();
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

  const renderSection = async (
    props: Partial<React.ComponentProps<typeof PluginsSettingsSection>> = {},
    lang: "en" | "ja" = "en",
  ) => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage={lang}>
          <PluginsSettingsSection pollIntervalMs={500} {...props} />
        </I18nProvider>,
      );
    });
  };

  it("loads catalog snapshot and displays plugins with badges, paths, and status", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") {
        return defaultCatalog;
      }
      if (cmd === "get_app_settings") {
        return { plugins: { vst3_paths: ["/extra/vst3"], clap_paths: [], disabled: [] } };
      }
      return null;
    });

    await renderSection();

    expect(mockInvoke).toHaveBeenCalledWith("get_plugin_catalog");
    expect(container.textContent).toContain("Pro-Q 3");
    expect(container.textContent).toContain("Diva");
    expect(container.textContent).toContain("Float Synth");
    expect(container.textContent).toContain("VST3");
    expect(container.textContent).toContain("CLAP (Experimental)");
    expect(container.textContent).not.toContain("VST3 (Experimental)");
    expect(container.textContent).toContain("Component failed AU validation");
    expect(container.textContent).toContain("Unconfirmed");
    expect(container.textContent).toContain("Changes apply on next project launch");
    expect(container.textContent).toContain("Catalog ready (4 plugins)");
    const failedPluginToggle = container.ownerDocument.getElementById("plugin-toggle-au:BrokenSynth") as HTMLInputElement | null;
    expect(failedPluginToggle?.checked).toBe(false);
    expect(failedPluginToggle?.disabled).toBe(true);
  });

  it("filters plugins by search query, format, and role", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") return defaultCatalog;
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      return null;
    });

    await renderSection();

    const searchInput = container.querySelector(".plugins-search-input") as HTMLInputElement;
    expect(searchInput).toBeTruthy();

    // 1. Search by name "Diva"
    await act(async () => {
      setNativeInputValue(searchInput, "Diva");
    });

    expect(container.textContent).toContain("Diva");
    expect(container.textContent).not.toContain("Pro-Q 3");

    // Clear search
    await act(async () => {
      setNativeInputValue(searchInput, "");
    });

    // 2. Filter by format VST3
    const formatSelect = container.querySelectorAll(".plugins-filter-select")[0] as HTMLSelectElement;
    await act(async () => {
      setNativeInputValue(formatSelect, "vst3");
    });

    expect(container.textContent).toContain("Pro-Q 3");
    expect(container.textContent).not.toContain("Diva");
    expect(container.textContent).not.toContain("Float Synth");

    // Reset format filter
    await act(async () => {
      setNativeInputValue(formatSelect, "all");
    });

    // 3. Filter by role "effect"
    const roleSelect = container.querySelectorAll(".plugins-filter-select")[1] as HTMLSelectElement;
    await act(async () => {
      setNativeInputValue(roleSelect, "effect");
    });

    expect(container.textContent).toContain("Pro-Q 3");
    expect(container.textContent).not.toContain("Diva");
  });

  it("accepts and filters the Rust midi_effect wire value", async () => {
    const midiEffect: PluginCatalogEntry = {
      id: "vst3:0123456789ABCDEF0123456789ABCDEF",
      backend: "vst3",
      support: "stable" as const,
      name: "Real-shaped MIDI Transform",
      role: "midi_effect",
      available: true,
      enabled: true,
      bundle_path: "C:\\Program Files\\Common Files\\VST3\\Vendor\\MidiTransform.vst3",
    };
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") {
        return {
          plugins: [defaultCatalog.plugins[0], midiEffect],
          status: { pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, phase: "ready", scan_id: 7, discovered: 2, stage: null, error: null },
        } satisfies PluginCatalogSnapshot;
      }
      if (cmd === "get_app_settings") {
        return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      }
      return null;
    });

    await renderSection();
    const roleSelect = container.querySelectorAll(".plugins-filter-select")[1] as HTMLSelectElement;
    await act(async () => {
      setNativeInputValue(roleSelect, "midi_effect");
    });

    expect(container.textContent).toContain("Real-shaped MIDI Transform");
    const roleBadge = container.querySelector(".plugin-badge.role-midi_effect");
    expect(roleBadge?.textContent).toBe("MIDI");
    expect(container.textContent).not.toContain("Pro-Q 3");
  });

  it("renders empty state when catalog is empty and offers scan", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") {
        return {
          plugins: [],
          status: { phase: "idle", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, scan_id: 0, discovered: 0, stage: null, error: null },
        };
      }
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      return null;
    });

    await renderSection();

    expect(container.textContent).toContain("No plugins discovered");
    expect(container.textContent).not.toContain("Scan your system to discover");
  });

  it("starts background scan and polls until completion", async () => {
    let currentPhase: "idle" | "scanning" | "ready" = "idle";
    let discovered = 0;
    const onPluginCatalogChange = vi.fn();
    const onPluginScanStarted = vi.fn();

    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") {
        return {
          plugins: currentPhase === "ready" ? defaultCatalog.plugins : [],
          status: { phase: currentPhase, scan_id: 1, discovered, stage: null, error: null },
        };
      }
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      if (cmd === "start_plugin_scan") {
        currentPhase = "scanning";
        discovered = 2;
        return { phase: "scanning", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, scan_id: 2, discovered: 2, stage: null, error: null };
      }
      if (cmd === "get_plugin_scan_status") {
        if (currentPhase === "scanning") {
          currentPhase = "ready";
          discovered = 4;
          return { phase: "ready", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, scan_id: 2, discovered: 4, stage: null, error: null };
        }
        return { phase: currentPhase, scan_id: 2, discovered, stage: null, error: null };
      }
      return null;
    });

    await renderSection({ onPluginCatalogChange, onPluginScanStarted });

    const scanBtn = container.querySelector(".btn-scan-plugins") as HTMLButtonElement;
    expect(scanBtn).toBeTruthy();

    await act(async () => {
      scanBtn.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith("start_plugin_scan");
    expect(onPluginScanStarted).toHaveBeenCalledTimes(1);
    expect(container.textContent).toContain("Scanning…");

    // Advance 500ms to poll get_plugin_scan_status
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    // Scan should now be complete and catalog reloaded
    expect(container.textContent).toContain("Catalog ready (4 plugins)");
    expect(container.textContent).toContain("Pro-Q 3");
    expect(onPluginCatalogChange).toHaveBeenLastCalledWith(expect.objectContaining({
      plugins: defaultCatalog.plugins,
      status: expect.objectContaining({ phase: "ready" }),
    }));
  });

  it("continues polling after a UI timeout while the scan worker is still running", async () => {
    let catalogLoads = 0;
    let statusPolls = 0;
    const onPluginCatalogChange = vi.fn();

    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") {
        catalogLoads += 1;
        if (catalogLoads === 1) {
          return {
            plugins: [],
            status: { phase: "timed_out", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, worker_running: true, scan_id: 5, discovered: 2, stage: "validating", error: "status request timed out" },
          };
        }
        return {
          ...defaultCatalog,
          status: { phase: "ready", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, worker_running: false, scan_id: 5, discovered: 4, stage: null, error: null },
        };
      }
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      if (cmd === "get_plugin_scan_status") {
        statusPolls += 1;
        if (statusPolls === 1) {
          return { phase: "timed_out", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, worker_running: true, scan_id: 5, discovered: 3, stage: "validating", error: "status request timed out" };
        }
        return { phase: "ready", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, worker_running: false, scan_id: 5, discovered: 4, stage: null, error: null };
      }
      return null;
    });

    await renderSection({ onPluginCatalogChange });
    expect(container.textContent).toContain("Scanning…");
    expect(container.textContent).not.toContain("timed out");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(statusPolls).toBe(1);
    expect(catalogLoads).toBe(1);
    expect(container.textContent).toContain("Scanning…");
    expect(container.textContent).not.toContain("timed out");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });

    expect(statusPolls).toBe(2);
    expect(catalogLoads).toBe(2);
    expect(container.textContent).toContain("Catalog ready (4 plugins)");
    expect(container.textContent).toContain("Pro-Q 3");
    expect(onPluginCatalogChange).toHaveBeenLastCalledWith(expect.objectContaining({
      plugins: defaultCatalog.plugins,
      status: expect.objectContaining({ phase: "ready", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, worker_running: false }),
    }));
  });

  it("reloads a same-count catalog replacement when revision changes during a scan", async () => {
    let loads = 0;
    const status = { phase: "timed_out", worker_running: true, scan_id: 1, discovered: 1, stage: "validating", error: null, pass_index: 2, remaining_bundles: 3, stop_reason: null, catalog_revision: 2 };
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") {
        loads++;
        return { plugins: [{ ...defaultCatalog.plugins[0], id: loads === 1 ? "old" : "new", name: loads === 1 ? "Old plugin" : "New plugin" }], status: { ...status, catalog_revision: loads } };
      }
      if (cmd === "get_plugin_scan_status") return status;
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      return null;
    });
    await renderSection();
    expect(container.textContent).toContain("Old plugin");
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    expect(container.textContent).toContain("New plugin");
    expect(container.textContent).not.toContain("Old plugin");
  });

  it("shows visible error on scan failure and timeout with retry option", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") {
        return {
          plugins: [],
          status: { phase: "failed", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, scan_id: 1, discovered: 0, stage: null, error: "Scanner terminated unexpectedly" },
        };
      }
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      return null;
    });

    await renderSection();

    expect(container.textContent).toContain("Scan failed: Scanner terminated unexpectedly");
  });

  it("shows the load error without a misleading 'no match' message", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") throw new Error("catalog unavailable");
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      return null;
    });
    await renderSection();
    expect(container.textContent).toContain("catalog unavailable");
    expect(container.textContent).not.toContain("No plugins match");
    expect(container.textContent).not.toContain("Opening project");
  });

  it("uses its own loading text while the catalog loads", async () => {
    mockInvoke.mockImplementation(() => new Promise(() => undefined));
    await renderSection();
    expect(container.textContent).toContain("Loading plugins");
    expect(container.textContent).not.toContain("Opening project");
  });

  it("surfaces a scan status polling failure instead of pretending the scan finished", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") {
        return { plugins: [], status: { phase: "scanning", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, scan_id: 1, discovered: 0, stage: null, error: null } };
      }
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      if (cmd === "get_plugin_scan_status") throw new Error("scan status unavailable");
      return null;
    });
    await renderSection();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(container.textContent).toContain("scan status unavailable");
  });

  it("toggles plugin enablement via dedicated set_plugin_preferences command", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") return defaultCatalog;
      if (cmd === "get_app_settings") {
        return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      }
      if (cmd === "set_plugin_preferences") {
        return null;
      }
      return null;
    });

    await renderSection();

    // Toggle Pro-Q 3 to disabled
    const checkbox = container.querySelector("#plugin-toggle-vst3\\:FabFilter\\ Pro-Q\\ 3") as HTMLInputElement;
    expect(checkbox).toBeTruthy();
    expect(checkbox.checked).toBe(true);

    await act(async () => {
      checkbox.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith("set_plugin_preferences", {
      preferences: {
        vst3_paths: [],
        clap_paths: [],
        disabled: ["vst3:FabFilter Pro-Q 3"],
      },
    });
  });

  it("adds and removes search paths via dedicated preferences command", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") return defaultCatalog;
      if (cmd === "get_app_settings") {
        return { plugins: { vst3_paths: ["/Library/Audio/Plug-Ins/VST3"], clap_paths: [], disabled: [] } };
      }
      if (cmd === "set_plugin_preferences") return null;
      return null;
    });

    await renderSection();

    // Verify existing path
    expect(container.textContent).toContain("/Library/Audio/Plug-Ins/VST3");

    // パスは手入力欄ではなくOSのフォルダ選択で追加する
    expect(container.querySelector(".plugins-path-input")).toBeNull();
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "plugin:dialog|open") {
        expect(args).toMatchObject({ options: { directory: true } });
        return "/custom/vst3/path";
      }
      if (cmd === "get_plugin_catalog") return defaultCatalog;
      return null;
    });
    const addBtn = container.querySelectorAll(".plugins-btn-add-path")[0] as HTMLButtonElement;
    expect(addBtn.textContent).toBe("Add folder…");
    await act(async () => {
      addBtn.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith("set_plugin_preferences", {
      preferences: {
        vst3_paths: ["/Library/Audio/Plug-Ins/VST3", "/custom/vst3/path"],
        clap_paths: [],
        disabled: [],
      },
    });

    // Remove the first path
    const removeBtns = container.querySelectorAll(".plugins-path-remove-btn");
    await act(async () => {
      (removeBtns[0] as HTMLButtonElement).click();
    });

    expect(mockInvoke).toHaveBeenCalledWith("set_plugin_preferences", {
      preferences: {
        vst3_paths: ["/custom/vst3/path"],
        clap_paths: [],
        disabled: [],
      },
    });
  });

  it("has no insert-into-track button; scan and enable toggles stay", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") return defaultCatalog;
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      return null;
    });

    await renderSection();

    expect(container.querySelector(".btn-insert-plugin")).toBeNull();
    expect(container.textContent).not.toContain("Insert to Track");
    expect(container.querySelectorAll("input[type=checkbox]").length).toBe(4);
  });

  it("does nothing when the folder dialog is cancelled", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_plugin_catalog") return defaultCatalog;
      if (cmd === "get_app_settings") return { plugins: { vst3_paths: [], clap_paths: [], disabled: [] } };
      return null;
    });
    await renderSection();
    await act(async () => { (container.querySelectorAll(".plugins-btn-add-path")[1] as HTMLButtonElement).click(); });
    expect(mockInvoke).not.toHaveBeenCalledWith("set_plugin_preferences", expect.anything());
  });
});
