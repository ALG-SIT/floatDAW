// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { StartupShell, isCommandNotFoundError } from "./StartupShell";
import { I18nProvider } from "../i18n";
import type { StartupState } from "../types";

// Mock App component so App editor mount can be asserted easily
vi.mock("../App", () => ({
  default: () => <div data-testid="daw-app-editor">DAW App Editor Mounted</div>,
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

  it("renders StartupHub when startup state is hub", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "hub", error: null } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      return null;
    });

    await renderShell();

    expect(container.querySelector('[data-testid="startup-hub"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="daw-app-editor"]')).toBeNull();
  });

  it("renders Loading view when startup state is loading", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "loading", error: null } as StartupState;
      }
      return null;
    });

    await renderShell();

    expect(container.querySelector('[data-testid="startup-loading"]')).not.toBeNull();
    expect(container.textContent).toContain("Opening project…");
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

  it("renders Error view when startup state is error", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "error", error: "Failed to load audio engine" } as StartupState;
      }
      return null;
    });

    await renderShell();

    expect(container.querySelector('[data-testid="startup-error"]')).not.toBeNull();
    expect(container.textContent).toContain("Failed to load audio engine");
    expect(container.textContent).toContain("Retry");
  });

  it("gracefully falls back to ready if get_startup_state is an unknown command (headless / legacy)", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        throw new Error("command not found: get_startup_state");
      }
      return null;
    });

    await renderShell();

    // Should mount App so headless / remote flow continues uninterrupted!
    expect(container.querySelector('[data-testid="daw-app-editor"]')).not.toBeNull();
  });

  it("triggers choose_startup_project and transitions to loading", async () => {
    let phase = "hub";
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "get_startup_state") {
        return { phase, error: null } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      if (cmd === "choose_startup_project") {
        phase = "loading";
        return null;
      }
      return null;
    });

    await renderShell();
    expect(container.querySelector('[data-testid="startup-hub"]')).not.toBeNull();

    // Click New Project button
    const newBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="action-new-project"]',
    );
    expect(newBtn).not.toBeNull();

    await act(async () => {
      newBtn?.click();
    });

    expect(mockInvoke).toHaveBeenCalledWith("choose_startup_project", {
      kind: "new",
      path: undefined,
    });
    expect(container.querySelector('[data-testid="startup-loading"]')).not.toBeNull();
  });

  it("allows cancelling loading to return to hub", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_startup_state") {
        return { phase: "loading", error: null } as StartupState;
      }
      if (cmd === "get_recent_projects") return [];
      return null;
    });

    await renderShell();
    expect(container.querySelector('[data-testid="startup-loading"]')).not.toBeNull();

    const cancelBtn = container.querySelector<HTMLButtonElement>(
      ".startup-loading-cancel",
    );
    expect(cancelBtn).not.toBeNull();

    await act(async () => {
      cancelBtn?.click();
    });

    // Returned to hub
    expect(container.querySelector('[data-testid="startup-hub"]')).not.toBeNull();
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
