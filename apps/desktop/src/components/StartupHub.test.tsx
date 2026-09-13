// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { StartupHub, formatRelativeTime } from "./StartupHub";
import { I18nProvider } from "../i18n";
import type { RecentProject, SampleProjectItem, TemplateItem } from "../types";

// Mock Tauri invoke
const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

describe("formatRelativeTime", () => {
  it("formats relative time correctly for English and Japanese", () => {
    const nowSec = Math.floor(Date.now() / 1000);
    expect(formatRelativeTime(nowSec - 10, "en")).toBe("Just now");
    expect(formatRelativeTime(nowSec - 10, "ja")).toBe("たった今");

    expect(formatRelativeTime(nowSec - 120, "en")).toBe("2 mins ago");
    expect(formatRelativeTime(nowSec - 120, "ja")).toBe("2 分前");

    expect(formatRelativeTime(nowSec - 7200, "en")).toBe("2 hours ago");
    expect(formatRelativeTime(nowSec - 7200, "ja")).toBe("2 時間前");

    expect(formatRelativeTime(nowSec - 86400, "en")).toBe("Yesterday");
    expect(formatRelativeTime(nowSec - 86400, "ja")).toBe("昨日");
  });
});

describe("StartupHub", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    mockInvoke.mockReset();
    mockInvoke.mockResolvedValue(null);
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  const renderHub = async (
    props: Partial<React.ComponentProps<typeof StartupHub>> = {},
    lang: "en" | "ja" = "en",
  ) => {
    const onChoose = props.onChooseProject ?? vi.fn();
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage={lang}>
          <StartupHub
            onChooseProject={onChoose}
            {...props}
          />
        </I18nProvider>,
      );
    });
    return { onChoose };
  };

  it("renders Welcome screen in English with primary action cards", async () => {
    const onChoose = vi.fn();
    await renderHub({ onChooseProject: onChoose }, "en");

    expect(container.textContent).toContain("Welcome to Float");
    expect(container.textContent).toContain("New Project");
    expect(container.textContent).toContain("Open Project…");

    const newBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="action-new-project"]',
    );
    expect(newBtn).not.toBeNull();
    await act(async () => {
      newBtn?.click();
    });
    expect(onChoose).toHaveBeenCalledWith({ kind: "new" });

    const openBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="action-open-project"]',
    );
    expect(openBtn).not.toBeNull();
    await act(async () => {
      openBtn?.click();
    });
    expect(onChoose).toHaveBeenCalledWith({ kind: "open" });
  });

  it("renders in Japanese with localized titles and labels", async () => {
    await renderHub({}, "ja");

    expect(container.textContent).toContain("Float へようこそ");
    expect(container.textContent).toContain("新規プロジェクト");
    expect(container.textContent).toContain("プロジェクトを開く…");
    expect(container.textContent).toContain("ホーム");
    expect(container.textContent).toContain("最近の項目");
    expect(container.textContent).toContain("テンプレート");
    expect(container.textContent).toContain("サンプル");
    expect(container.textContent).toContain("設定");
  });

  it("displays recent projects and allows opening and removing", async () => {
    const onChoose = vi.fn();
    const onRemove = vi.fn();
    const recents: RecentProject[] = [
      {
        name: "My Song",
        path: "/music/my-song.floatproj",
        last_opened_unix: Math.floor(Date.now() / 1000) - 300,
        available: true,
      },
      {
        name: "Missing Project",
        path: "/music/missing.floatproj",
        last_opened_unix: Math.floor(Date.now() / 1000) - 86400,
        available: false,
      },
    ];

    await renderHub({
      onChooseProject: onChoose,
      onRemoveRecent: onRemove,
      recentProjects: recents,
    });

    expect(container.textContent).toContain("My Song");
    expect(container.textContent).toContain("Missing Project");
    expect(container.textContent).toContain("Unavailable");

    // Click available project to open
    const openRecentBtn = container.querySelector<HTMLButtonElement>(
      '.startup-hub-recent-open-btn',
    );
    await act(async () => {
      openRecentBtn?.click();
    });
    expect(onChoose).toHaveBeenCalledWith({
      kind: "open",
      path: "/music/my-song.floatproj",
    });

    // Remove button
    const removeBtn = container.querySelector<HTMLButtonElement>(
      '.startup-hub-row-action',
    );
    await act(async () => {
      removeBtn?.click();
    });
    expect(onRemove).toHaveBeenCalledWith("/music/my-song.floatproj");
  });

  it("supports searching and filtering on the Recent tab", async () => {
    const recents: RecentProject[] = [
      {
        name: "Alpha Synth",
        path: "/projects/alpha.floatproj",
        last_opened_unix: Math.floor(Date.now() / 1000),
        available: true,
      },
      {
        name: "Beta Beats",
        path: "/projects/beta.floatproj",
        last_opened_unix: Math.floor(Date.now() / 1000),
        available: true,
      },
    ];

    await renderHub({ recentProjects: recents, initialTab: "recent" });

    expect(container.textContent).toContain("Alpha Synth");
    expect(container.textContent).toContain("Beta Beats");

    const searchInput = container.querySelector<HTMLInputElement>(
      '.startup-hub-search-bar input',
    );
    expect(searchInput).not.toBeNull();

    // Filter for Alpha
    const nativeInputValueSetter = Object.getOwnPropertyDescriptor(
      window.HTMLInputElement.prototype,
      "value",
    )?.set;
    await act(async () => {
      if (searchInput && nativeInputValueSetter) {
        nativeInputValueSetter.call(searchInput, "alpha");
        searchInput.dispatchEvent(new Event("input", { bubbles: true }));
      }
    });

    expect(container.textContent).toContain("Alpha Synth");
    expect(container.textContent).not.toContain("Beta Beats");
  });

  it("shows useful empty state for Templates with real actions", async () => {
    const onChoose = vi.fn();
    await renderHub({ onChooseProject: onChoose, initialTab: "templates" });

    expect(container.textContent).toContain("Project Templates");
    expect(container.textContent).toContain("No templates configured yet");

    const startBlankBtn = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".startup-hub-btn-primary"),
    ).find((b) => b.textContent?.includes("Start Blank Project"));

    expect(startBlankBtn).toBeDefined();
    await act(async () => {
      startBlankBtn?.click();
    });
    expect(onChoose).toHaveBeenCalledWith({ kind: "new" });
  });

  it("renders template items when provided", async () => {
    const templates: TemplateItem[] = [
      {
        id: "electronic",
        name: "Electronic 128 BPM",
        description: "Includes synth lead, bass, and 909 kit.",
        bpm: 128,
        tracks: 4,
        badge: "Popular",
      },
    ];

    await renderHub({ templates, initialTab: "templates" });
    expect(container.textContent).toContain("Electronic 128 BPM");
    expect(container.textContent).toContain("128 BPM");
    expect(container.textContent).toContain("4 tracks");
    expect(container.textContent).toContain("Popular");
  });

  it("shows useful empty state for Samples with Settings and Open actions", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_app_settings") {
        return {
          general: { language: "en", terminology_mode: "friendly" },
          audio: {
            output_device: null,
            sample_rate: 48000,
            buffer_size: 256,
            default_input_device: null,
            metronome_volume: 0.8,
          },
          library: { loop_folders: [] },
          ai: {
            provider: null,
            endpoint: null,
            model: null,
            timeout_seconds: null,
            cloud_consent: false,
          },
        };
      }
      return [];
    });

    await renderHub({ initialTab: "samples" });

    expect(container.textContent).toContain("Demo Projects & Samples");
    expect(container.textContent).toContain("No sample projects installed");

    const openSettingsBtn = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".startup-hub-btn-primary"),
    ).find((b) => b.textContent?.includes("Open Settings"));

    expect(openSettingsBtn).toBeDefined();
    await act(async () => {
      openSettingsBtn?.click();
    });

    // Should fetch settings and open SettingsModal
    expect(mockInvoke).toHaveBeenCalledWith("get_app_settings");
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
  });

  it("renders sample projects when provided", async () => {
    const samples: SampleProjectItem[] = [
      {
        id: "demo-song",
        name: "Sunset Flight",
        author: "Float Team",
        description: "Full pop arrangement with vocal comps and synths.",
        genre: "Synthpop",
        path: "/samples/sunset.floatproj",
        available: true,
      },
    ];

    const onChoose = vi.fn();
    await renderHub({
      samples,
      onChooseProject: onChoose,
      initialTab: "samples",
    });

    expect(container.textContent).toContain("Sunset Flight");
    expect(container.textContent).toContain("by Float Team");
    expect(container.textContent).toContain("Synthpop");

    const openBtn = container.querySelector<HTMLButtonElement>(
      ".startup-hub-item-card .startup-hub-btn",
    );
    await act(async () => {
      openBtn?.click();
    });
    expect(onChoose).toHaveBeenCalledWith({
      kind: "open",
      path: "/samples/sunset.floatproj",
    });
  });

  it("handles keyboard shortcuts Cmd+N and Cmd+O", async () => {
    const onChoose = vi.fn();
    await renderHub({ onChooseProject: onChoose });

    // Cmd+N
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", { key: "n", metaKey: true }),
      );
    });
    expect(onChoose).toHaveBeenCalledWith({ kind: "new" });

    // Cmd+O
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", { key: "o", metaKey: true }),
      );
    });
    expect(onChoose).toHaveBeenCalledWith({ kind: "open" });
  });
});
