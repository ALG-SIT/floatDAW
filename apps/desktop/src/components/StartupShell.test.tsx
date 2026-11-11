// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { StartupShell, isCommandNotFoundError } from "./StartupShell";
import { I18nProvider } from "../i18n";
import type { ProjectTemplateEntry, StartupState } from "../types";

// Mock App component so App editor mount can be asserted easily
vi.mock("../App", () => ({
  default: ({ skipProjectStart, pluginCatalogVersion }: { skipProjectStart?: boolean; pluginCatalogVersion?: string }) => (
    <div data-testid="daw-app-editor" data-skip-start={String(skipProjectStart)} data-plugin-catalog-version={pluginCatalogVersion}>
      DAW App Editor Mounted
    </div>
  ),
}));

// Mock Tauri invoke
const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

describe("isCommandNotFoundError", () => {
  it("detects unknown command and 404 errors", () => {
    expect(isCommandNotFoundError(new Error("command not found"))).toBe(true);
    expect(isCommandNotFoundError(new Error("unknown command: get_startup_state"))).toBe(true);
    expect(isCommandNotFoundError(new Error("HTTP 404 Not Found"))).toBe(true);
    expect(isCommandNotFoundError(new Error("Database locked"))).toBe(false);
    expect(isCommandNotFoundError(null)).toBe(false);
  });
});

describe("StartupShell", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    mockInvoke.mockReset();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => { root.unmount(); });
    container.remove();
  });

  const renderShell = async (
    props: Partial<React.ComponentProps<typeof StartupShell>> = {},
  ) => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <StartupShell {...props} />
        </I18nProvider>,
      );
    });
  };

  it("passes the actual non-interactive launch flag into the ready editor", async () => {
    await renderShell({ initialState: { phase: "ready", error: null, non_interactive: true }, disablePolling: true });
    expect(container.querySelector('[data-testid="daw-app-editor"]')?.getAttribute("data-skip-start")).toBe("true");
    await act(async () => { root.unmount(); });
  });

  it("renders StartupHub when startup state is hub", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "hub", error: null } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "list_project_templates") return [];
      return null;
    });

    await renderShell();

    expect(container.querySelector('[data-testid="startup-hub"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="daw-app-editor"]')).toBeNull();
  });

  it("keeps project loading indeterminate when the backend has no progress details", async () => {
    await renderShell({ initialState: { phase: "loading", error: null }, disablePolling: true });
    const progress = container.querySelector('[role="progressbar"]');
    expect(progress?.getAttribute("aria-valuenow")).toBeNull();
    expect(container.textContent).not.toContain("Preparing audio engine");
    expect(container.textContent).not.toContain("drive access permission");
  });

  it("renders Loading view without fake cancel button when startup state is loading", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "loading", error: null } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "list_project_templates") return [];
      return null;
    });

    await renderShell();

    expect(container.querySelector('[data-testid="startup-loading"]')).not.toBeNull();
    expect(container.textContent).toContain("Opening project…");
    // Verifies Point 1: No fake cancel button once loading is in progress
    expect(container.querySelector(".startup-loading-cancel")).toBeNull();
  });

  it("uses a recent project's real name as the loading heading with indeterminate progress", async () => {
    await renderShell({
      initialState: { phase: "loading", error: null },
      initialProjectChoice: { kind: "open", path: "/preview/projects/Morning Sketch.floatproj" },
      initialRecentProjects: [{
        name: "Morning Sketch",
        path: "/preview/projects/Morning Sketch.floatproj",
        last_opened_unix: 0,
        available: true,
      }],
      disablePolling: true,
    });
    const card = container.querySelector('[data-testid="startup-loading"]');
    expect(card?.querySelector("h2")?.textContent).toBe("Morning Sketch");
    expect(card?.querySelector('[role="status"]')?.textContent).toBe("Opening project…");
    expect(card?.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")).toBeNull();
  });

  it("shows the selected recent project name while opening it", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "choose_startup_project") return null;
      if (cmd === "get_startup_state") return { phase: "loading", error: null } as StartupState;
      return null;
    });
    await renderShell({
      initialState: { phase: "hub", error: null },
      initialRecentProjects: [{
        name: "Morning Sketch",
        path: "/music/morning.floatproj",
        last_opened_unix: 0,
        available: true,
      }],
      disablePolling: true,
    });
    await act(async () => {
      container.querySelector<HTMLButtonElement>(".startup-hub-recent-open-btn")?.click();
    });
    expect(container.querySelector('[data-testid="startup-loading"]')?.textContent).toContain("Morning Sketch");
    expect(container.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")).toBeNull();
  });

  it("mounts DAW App when startup state is ready", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "ready", error: null } as StartupState;
      }
      return null;
    });

    await renderShell();

    expect(container.querySelector('[data-testid="daw-app-editor"]')).not.toBeNull();
    expect(container.textContent).toContain("DAW App Editor Mounted");
  });

  it("shows plug-in scan progress before mounting the editor", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "ready", error: null } as StartupState;
      }
      if (cmd === "get_plugin_scan_status") {
        return { phase: "scanning", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, scan_id: 1, discovered: 3, stage: null, error: null };
      }
      return null;
    });

    await renderShell();

    expect(container.querySelector('[data-testid="plugin-scan-startup"]')).not.toBeNull();
    expect(container.textContent).toContain("3 plug-ins found");
    expect(container.textContent).toContain("Float");
    expect(container.querySelector('[role="progressbar"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="daw-app-editor"]')).toBeNull();
  });

  it("continues into the editor after a scan timeout without blocking on a repeated error", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "ready", error: null } as StartupState;
      }
      if (cmd === "get_plugin_scan_status") {
        return { phase: "timed_out", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1, scan_id: 1, discovered: 2, stage: null, error: "Scan exceeded the deadline" };
      }
      return null;
    });

    await renderShell();

    expect(container.textContent).not.toContain("Scan exceeded the deadline");
    expect(container.querySelector('[data-testid="daw-app-editor"]')).not.toBeNull();
  });

  it("continues polling a timed-out scan worker and updates the catalog without a blocking notice", async () => {
    vi.useFakeTimers();
    try {
      let statusPolls = 0;
      mockInvoke.mockImplementation(async (cmd) => {
        if (cmd === "get_startup_state") return { phase: "ready", error: null } as StartupState;
        if (cmd === "get_plugin_scan_status") {
          statusPolls += 1;
          if (statusPolls === 1) {
            return { phase: "timed_out", worker_running: true, scan_id: 9, discovered: 2, stage: "validating", error: "Scan exceeded the deadline", pass_index: 1, remaining_bundles: null, stop_reason: null, catalog_revision: 1 };
          }
          return { phase: "timed_out", worker_running: false, scan_id: 9, discovered: 4, stage: null, error: "Scan exceeded the deadline", pass_index: 2, remaining_bundles: null, stop_reason: null, catalog_revision: 2 };
        }
        return null;
      });

      await renderShell();
      expect(container.textContent).not.toContain("Scan exceeded the deadline");
      const editor = container.querySelector('[data-testid="daw-app-editor"]');
      expect(editor?.getAttribute("data-plugin-catalog-version")).toBe("1");

      await act(async () => {
        await vi.advanceTimersByTimeAsync(250);
      });
      expect(statusPolls).toBe(2);
      expect(container.querySelector('[data-testid="daw-app-editor"]')?.getAttribute("data-plugin-catalog-version"))
        .toBe("2");

      await act(async () => {
        await vi.advanceTimersByTimeAsync(1000);
      });
      expect(statusPolls).toBe(2);
    } finally {
      await act(async () => { root.unmount(); });
      vi.useRealTimers();
    }
  });

  it("shows continuing passes without remounting the editor and uses catalog revision", async () => {
    vi.useFakeTimers();
    try {
      let polls = 0;
      mockInvoke.mockImplementation(async (cmd) => {
        if (cmd === "get_startup_state") return { phase: "ready", error: null };
        if (cmd === "get_plugin_scan_status") {
          polls++;
          return { phase: "timed_out", worker_running: polls < 3, scan_id: 9, discovered: 2, stage: "validating", error: null, pass_index: polls, remaining_bundles: 4, stop_reason: polls < 3 ? null : "no_progress", catalog_revision: polls };
        }
        return null;
      });
      await renderShell();
      const editor = container.querySelector('[data-testid="daw-app-editor"]');
      expect(container.textContent).toContain("Pass 1");
      expect(container.textContent).toContain("4 bundles");
      await act(async () => { await vi.advanceTimersByTimeAsync(250); });
      expect(container.querySelector('[data-testid="daw-app-editor"]')).toBe(editor);
      expect(container.textContent).toContain("Pass 2");
      expect(editor?.getAttribute("data-plugin-catalog-version")).toBe("2");
      await act(async () => { await vi.advanceTimersByTimeAsync(250); });
      expect(container.textContent).toContain("Rescan");
    } finally { await act(async () => { root.unmount(); }); vi.useRealTimers(); }
  });

  it("renders Error view when startup state is error", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "error", error: "Failed to load audio engine" } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "list_project_templates") return [];
      return null;
    });

    await renderShell();

    expect(container.querySelector('[data-testid="startup-error"]')).not.toBeNull();
    expect(container.textContent).toContain("Failed to load audio engine");
    expect(container.textContent).toContain("Retry");
    expect(container.textContent).toContain("Back to Hub");
  });

  it("treats get_startup_state failure as actionable error without blanket ready fallback", async () => {
    // Verifies Point 2: no blanket ready fallback on errors / 404 / unknown command
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        throw new Error("HTTP 404: unknown command: get_startup_state");
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "list_project_templates") return [];
      return null;
    });

    await renderShell();

    // Must NOT fallback to mounting App!
    expect(container.querySelector('[data-testid="daw-app-editor"]')).toBeNull();
    // Must display actionable error
    expect(container.querySelector('[data-testid="startup-error"]')).not.toBeNull();
    expect(container.textContent).toContain("unknown command: get_startup_state");
  });

  it("returns to hub when native picker is cancelled without changing backend phase", async () => {
    // Verifies Point 1: native picker cancel should return to hub via backend status
    let backendPhase = "hub";
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: backendPhase, error: null } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "list_project_templates") return [];
      if (cmd === "choose_startup_project") {
        // User cancelled native picker: backend remains in hub
        backendPhase = "hub";
        return null;
      }
      return null;
    });

    await renderShell();
    expect(container.querySelector('[data-testid="startup-hub"]')).not.toBeNull();

    const newBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="action-new-project"]',
    );
    await act(async () => {
      newBtn?.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith("choose_startup_project", {
      kind: "new",
      path: undefined,
    });
    // Remains on Hub because backend phase was hub
    expect(container.querySelector('[data-testid="startup-hub"]')).not.toBeNull();
  });

  it("transitions to loading when choose_startup_project accepts a project", async () => {
    let backendPhase = "hub";
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: backendPhase, error: null } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "list_project_templates") return [];
      if (cmd === "choose_startup_project") {
        backendPhase = "loading";
        return null;
      }
      return null;
    });

    await renderShell();
    expect(container.querySelector('[data-testid="startup-hub"]')).not.toBeNull();

    const newBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="action-new-project"]',
    );
    await act(async () => {
      newBtn?.click();
    });

    expect(container.querySelector('[data-testid="startup-loading"]')).not.toBeNull();
    // No fake cancel button
    expect(container.querySelector(".startup-loading-cancel")).toBeNull();
  });

  it("skips the second project-start overlay after creating a project from the startup hub", async () => {
    let phase: StartupState["phase"] = "ready";
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") return { phase, error: null } as StartupState;
      if (cmd === "choose_startup_project") { phase = "ready"; return null; }
      if (cmd === "get_recent_projects" || cmd === "list_project_templates") return [];
      return null;
    });
    await renderShell({ initialState: { phase: "hub", error: null }, disablePolling: true });
    await act(async () => container.querySelector<HTMLButtonElement>('[data-testid="action-new-project"]')?.click());
    expect(container.querySelector('[data-testid="daw-app-editor"]')?.getAttribute("data-skip-start")).toBe("true");
  });

  it("wires create_startup_from_template and does not call choose_startup_project", async () => {
    // Verifies Point 6: create_startup_from_template wiring
    let backendPhase = "hub";
    const templates: ProjectTemplateEntry[] = [
      {
        id: "factory:beat",
        name: "Beat production",
        description: "A bass and lead instrument ready for MIDI.",
        factory_key: "beat",
        kind: "template",
        user_created: false,
        required_plugins: ["builtin:float.synth"],
      },
    ];

    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: backendPhase, error: null } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "list_project_templates") return templates;
      if (cmd === "create_startup_from_template") {
        backendPhase = "loading";
        return null;
      }
      return null;
    });

    await renderShell({ initialTemplates: templates });

    // Navigate to templates tab
    const navBtn = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".startup-hub-nav-item"),
    ).find((b) => b.textContent?.includes("Templates"));
    await act(async () => {
      navBtn?.click();
    });

    // Find and click create button for template
    const createBtn = container.querySelector<HTMLButtonElement>(
      '.startup-hub-item-card .startup-hub-btn',
    );
    expect(createBtn).not.toBeNull();
    await act(async () => {
      createBtn?.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith("create_startup_from_template", {
      templateId: "factory:beat",
      template_id: "factory:beat",
      path: undefined,
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("choose_startup_project", expect.anything());
    expect(container.querySelector('[data-testid="startup-loading"]')).not.toBeNull();
  });

  it("allows returning to hub with inline last error from error view", async () => {
    // Verifies Point 5: startup status errors should not auto disappear; user can return hub with inline last error
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "error", error: "Audio engine crashed" } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "list_project_templates") return [];
      return null;
    });

    await renderShell();
    expect(container.querySelector('[data-testid="startup-error"]')).not.toBeNull();

    // Click "Back to Hub"
    const backBtn = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".startup-hub-btn"),
    ).find((b) => b.textContent?.includes("Back to Hub"));
    expect(backBtn).toBeDefined();

    await act(async () => {
      backBtn?.click();
    });

    // Should now show Hub with inline error banner
    expect(container.querySelector('[data-testid="startup-hub"]')).not.toBeNull();
    const banner = container.querySelector('[data-testid="startup-hub-error-banner"]');
    expect(banner).not.toBeNull();
    expect(banner?.textContent).toContain("Audio engine crashed");

    // Can still click New Project or Open Project from here
    expect(container.querySelector('[data-testid="action-new-project"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="action-open-project"]')).not.toBeNull();
  });

  it("rearms polling when retry is clicked", async () => {
    // Verifies Point 2 & 5: retry polls correctly and rearms
    let phase = "error";
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase, error: phase === "error" ? "Network failed" : null } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "list_project_templates") return [];
      return null;
    });

    await renderShell();
    expect(container.querySelector('[data-testid="startup-error"]')).not.toBeNull();

    // Now backend becomes ready upon retry
    phase = "ready";
    const retryBtn = container.querySelector<HTMLButtonElement>(
      '.startup-hub-btn-primary',
    );
    await act(async () => {
      retryBtn?.click();
    });

    // Polling rearms and mounts App
    expect(container.querySelector('[data-testid="daw-app-editor"]')).not.toBeNull();
  });

  it("removes recent project when requested", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") return { phase: "hub", error: null };
      if (cmd === "get_recent_projects") {
        return [
          {
            name: "Song A",
            path: "/a.floatproj",
            last_opened_unix: 1700000000,
            available: true,
          },
        ];
      }
      if (cmd === "list_project_templates") return [];
      if (cmd === "remove_recent_project") return null;
      return null;
    });

    await renderShell();
    expect(container.textContent).toContain("Song A");

    const removeBtn = container.querySelector<HTMLButtonElement>(
      ".startup-hub-row-action",
    );
    expect(removeBtn).not.toBeNull();

    await act(async () => {
      removeBtn?.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith("remove_recent_project", {
      path: "/a.floatproj",
    });
  });
});
