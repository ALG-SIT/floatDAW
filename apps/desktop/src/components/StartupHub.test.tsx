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
  it("formats relative time in the active UI language", () => {
    const nowSec = Math.floor(Date.now() / 1000);
    expect(formatRelativeTime(nowSec - 10, "en")).toBe("Just now");
    expect(formatRelativeTime(nowSec - 10, "ja")).toBe("たった今");
    expect(formatRelativeTime(nowSec - 10, "fr")).toBe("À l’instant");

    expect(formatRelativeTime(nowSec - 120, "en")).toBe("2 minutes ago");
    expect(formatRelativeTime(nowSec - 120, "ja")).toBe("2 分前");
    expect(formatRelativeTime(nowSec - 120, "es")).toBe("hace 2 minutos");

    expect(formatRelativeTime(nowSec - 7200, "en")).toBe("2 hours ago");
    expect(formatRelativeTime(nowSec - 7200, "zh-Hant")).toBe("2 小時前");

    expect(formatRelativeTime(nowSec - 86400, "en")).toBe("yesterday");
    expect(formatRelativeTime(nowSec - 86400, "ja")).toBe("昨日");
    expect(formatRelativeTime(nowSec - 86400, "de")).toBe("gestern");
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
    expect(container.querySelectorAll(".startup-hub-brand")).toHaveLength(1);
    expect(container.querySelector(".startup-hub-home-brand")).toBeNull();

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
    expect(container.querySelector(".startup-hub-home-recents-table")).not.toBeNull();
    expect(container.querySelector(".startup-hub-home-recents-table thead")?.textContent).toContain("Name");
    expect(container.querySelector(".startup-hub-home-recents-table thead")?.textContent).toContain("Last opened");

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
            jev_enabled: false,
            jev_endpoint: "https://api.typesafe.ai/v1/systemone",
            jev_model: "jev-latest",
            jev_cloud_consent: false,
            partner_reasoning: false,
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

  it("uses ordinary navigation buttons with aria-current without role=tablist", async () => {
    await renderHub({ initialTab: "home" });

    const nav = container.querySelector(".startup-hub-nav");
    expect(nav?.getAttribute("role")).toBeNull();

    const homeBtn = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".startup-hub-nav-item"),
    ).find((b) => b.textContent?.includes("Home"));
    const recentBtn = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".startup-hub-nav-item"),
    ).find((b) => b.textContent?.includes("Recent"));

    expect(homeBtn?.getAttribute("role")).toBeNull();
    expect(homeBtn?.getAttribute("aria-current")).toBe("page");
    expect(recentBtn?.getAttribute("aria-current")).toBeNull();

    await act(async () => {
      recentBtn?.click();
    });

    expect(homeBtn?.getAttribute("aria-current")).toBeNull();
    expect(recentBtn?.getAttribute("aria-current")).toBe("page");
  });

  it("surfaces visible retryable error when get_app_settings fails", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_app_settings") {
        throw new Error("Disk read error: settings.json corrupted");
      }
      return [];
    });

    await renderHub();

    const settingsBtn = container.querySelector<HTMLButtonElement>(
      ".startup-hub-settings-btn",
    );
    expect(settingsBtn).not.toBeNull();

    await act(async () => {
      settingsBtn?.click();
    });

    // Should NOT be invisible! Surfaces retryable visible error dialog
    const errorDialog = container.querySelector('[data-testid="settings-load-error"]');
    expect(errorDialog).not.toBeNull();
    expect(errorDialog?.textContent).toContain("Disk read error: settings.json corrupted");
    expect(container.textContent).toContain("Retry loading");

    // One header x closes the dialog; the duplicate footer "Close" button is gone.
    const dialog = container.querySelector<HTMLElement>("[role='dialog']")!;
    const closeButtons = Array.from(dialog.querySelectorAll<HTMLButtonElement>("button"))
      .filter((button) => button.textContent?.trim() === "Close" || button.getAttribute("aria-label") === "Close");
    expect(closeButtons).toHaveLength(1);
    expect(closeButtons[0].closest(".modal-header")).not.toBeNull();
    await act(async () => closeButtons[0].click());
    expect(container.querySelector('[data-testid="settings-load-error"]')).toBeNull();
  });

  it("allows closing settings while read-only settings and device loading is pending", async () => {
    let resolveSettings!: (value: unknown) => void;
    mockInvoke.mockImplementation((cmd) => {
      if (cmd === "get_app_settings") {
        return new Promise((resolve) => {
          resolveSettings = resolve;
        });
      }
      return [];
    });

    await renderHub();
    await act(async () => {
      container.querySelector<HTMLButtonElement>(".startup-hub-settings-btn")?.click();
    });
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();

    await act(async () => {
      resolveSettings({});
    });
  });

  it("does not let a stale settings rejection poison a reopened dialog", async () => {
    const requests: Array<{
      resolve: (value: unknown) => void;
      reject: (reason: unknown) => void;
    }> = [];
    const settings = {
      general: { language: "en", terminology_mode: "friendly" },
      audio: {
        output_device: null,
        sample_rate: 48000,
        buffer_size: 256,
        default_input_device: null,
        metronome_volume: 0.8,
      },
      library: { loop_folders: [] },
      ai: null,
    };
    mockInvoke.mockImplementation((cmd) => {
      if (cmd === "get_app_settings") {
        return new Promise((resolve, reject) => requests.push({ resolve, reject }));
      }
      return [];
    });

    await renderHub();
    const settingsButton = () =>
      container.querySelector<HTMLButtonElement>(".startup-hub-settings-btn");
    await act(async () => settingsButton()?.click());
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });
    await act(async () => settingsButton()?.click());
    expect(requests).toHaveLength(2);

    await act(async () => requests[0].reject(new Error("stale read failure")));
    expect(container.textContent).not.toContain("stale read failure");
    await act(async () => requests[1].resolve(settings));
    expect(container.querySelector("#settings-dialog-title")).not.toBeNull();
  });

  it("re-analyzes and rescans the loop library from Settings before a project is open", async () => {
    const calls: string[] = [];
    mockInvoke.mockImplementation(async (cmd) => {
      calls.push(cmd);
      if (cmd === "get_app_settings") {
        return {
          general: { language: "en", terminology_mode: "friendly" },
          audio: { output_device: null, sample_rate: 48000, buffer_size: 256, default_input_device: null, metronome_volume: 0.8 },
          library: { loop_folders: ["/audio/loops"] },
          ai: null,
        };
      }
      if (cmd === "get_loop_library_index_status") return { indexing: false, total: 12, embedded: 11, last_error: null, retry_pending: false };
      if (cmd === "reanalyze_loop_library" || cmd === "refresh_loop_library_index") return {};
      return [];
    });
    await renderHub();
    await act(async () => { container.querySelector<HTMLButtonElement>(".startup-hub-settings-btn")?.click(); });
    const loopTab = Array.from(container.querySelectorAll<HTMLButtonElement>(".settings-tabs button"))
      .find(b => b.textContent?.includes("Loop library"));
    await act(async () => { loopTab?.click(); });
    expect(container.textContent).toContain("11");
    const button = (label: string) => Array.from(container.querySelectorAll<HTMLButtonElement>("button"))
      .find(b => b.textContent === label);
    expect(button("Check for new loops")).toBeDefined();
    await act(async () => { button("Check for new loops")?.click(); });
    await act(async () => { button("Re-analyze loops")?.click(); });
    expect(calls).toContain("refresh_loop_library_index");
    expect(calls).toContain("reanalyze_loop_library");
  });

  it("distinguishes saved pending audio notice from applied when projectless", async () => {
    let savedPayload: unknown = null;
    mockInvoke.mockImplementation(async (cmd, args) => {
      if (cmd === "get_app_settings") {
        return {
          general: { language: "en", terminology_mode: "friendly" },
          audio: {
            output_device: null,
            sample_rate: 44100,
            buffer_size: 256,
            default_input_device: null,
            metronome_volume: 0.8,
          },
          library: { loop_folders: [] },
          ai: null,
        };
      }
      if (cmd === "set_app_settings") {
        savedPayload = args;
        return null;
      }
      return [];
    });

    await renderHub();

    // Open settings
    const settingsBtn = container.querySelector<HTMLButtonElement>(
      ".startup-hub-settings-btn",
    );
    await act(async () => {
      settingsBtn?.click();
    });

    // Switch to Audio tab in SettingsModal
    const audioTabBtn = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".settings-tabs button"),
    ).find((b) => b.textContent?.includes("Audio"));
    await act(async () => {
      audioTabBtn?.click();
    });

    // Click Apply Audio button
    const applyBtn = container.querySelector<HTMLButtonElement>(".btn-confirm");
    expect(applyBtn).not.toBeNull();
    await act(async () => {
      applyBtn?.click();
    });

    expect(savedPayload).toEqual(
      expect.objectContaining({
        applyAudio: true,
      }),
    );
    // Projectless notice must say saved pending, not applied
    expect(container.textContent).toContain(
      "Audio settings saved. They will be applied when a project is opened.",
    );
  });

  it("displays translated factory templates and samples, and literal user templates", async () => {
    const templates: any[] = [
      {
        id: "factory:beat",
        name: "Beat production",
        description: "A bass and lead instrument ready for MIDI.",
        factory_key: "beat",
        kind: "template",
        user_created: false,
        required_plugins: ["builtin:float.synth"],
      },
      {
        id: "user:custom1",
        name: "My Synthwave Template",
        description: "Custom template with multiple tracks.",
        factory_key: null,
        kind: "template",
        user_created: true,
        required_plugins: [],
      },
      {
        id: "factory:pixel",
        name: "Pixel Lanterns",
        description: "A chill retro-game tune.",
        factory_key: "pixel",
        kind: "sample",
        user_created: false,
        required_plugins: ["builtin:float.synth"],
      },
    ];

    // In Japanese
    await renderHub({ templates, initialTab: "templates" }, "ja");

    // Factory template translated: "ビート制作"
    expect(container.textContent).toContain("ビート制作");
    // User template literal: "My Synthwave Template" and "カスタム" badge
    expect(container.textContent).toContain("My Synthwave Template");
    expect(container.textContent).toContain("カスタム");

    // In Samples tab in Japanese
    const sampleNavBtn = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".startup-hub-nav-item"),
    ).find((b) => b.textContent?.includes("サンプル"));
    await act(async () => {
      sampleNavBtn?.click();
    });

    // Factory sample translated: "ピクセル・ランタン"
    expect(container.textContent).toContain("ピクセル・ランタン");
  });

  it("calls onCreateFromTemplate instead of choose_startup_project for templates", async () => {
    const onCreateFromTemplate = vi.fn();
    const onChoose = vi.fn();
    const templates: any[] = [
      {
        id: "factory:mixing",
        name: "Mixing",
        description: "Four audio tracks with built-in EQ.",
        factory_key: "mixing",
        kind: "template",
        user_created: false,
        required_plugins: ["builtin:float.eq"],
      },
    ];

    await renderHub({
      templates,
      onCreateFromTemplate,
      onChooseProject: onChoose,
      initialTab: "templates",
    });

    const createBtn = container.querySelector<HTMLButtonElement>(
      ".startup-hub-item-card .startup-hub-btn",
    );
    expect(createBtn).not.toBeNull();
    await act(async () => {
      createBtn?.click();
    });

    expect(onCreateFromTemplate).toHaveBeenCalledWith("factory:mixing");
    expect(onChoose).not.toHaveBeenCalled();
  });

  it("displays inline last error banner and allows dismissing or retrying", async () => {
    const onRetry = vi.fn();
    const onClearError = vi.fn();

    await renderHub({
      lastError: "Failed to open project: file not found",
      onRetry,
      onClearError,
    });

    const banner = container.querySelector('[data-testid="startup-hub-error-banner"]');
    expect(banner).not.toBeNull();
    expect(banner?.textContent).toContain("Failed to open project: file not found");

    const retryBtn = banner?.querySelector<HTMLButtonElement>(".startup-hub-btn-secondary");
    await act(async () => {
      retryBtn?.click();
    });
    expect(onRetry).toHaveBeenCalled();

    const closeBtn = banner?.querySelector<HTMLButtonElement>(".notice-dismiss");
    await act(async () => {
      closeBtn?.click();
    });
    expect(onClearError).toHaveBeenCalled();
  });

  it("labels built-in included for native samples/templates and only counts external plugins", async () => {
    const templates: any[] = [
      {
        id: "factory:beat",
        name: "Beat template",
        description: "Built-in synth only",
        factory_key: "beat",
        kind: "template",
        user_created: false,
        required_plugins: ["builtin:float.synth"],
      },
      {
        id: "user:external",
        name: "External Proj",
        description: "Requires external VST3 and built-in EQ",
        factory_key: null,
        kind: "template",
        user_created: true,
        required_plugins: ["vst3:Serum", "builtin:float.eq"],
      },
    ];

    await renderHub({
      templates,
      initialTab: "templates",
    });

    const cards = container.querySelectorAll(".startup-hub-item-card");
    expect(cards.length).toBe(2);

    // First card: built-in only -> Built-in included, NOT "1 plugin(s) required"
    expect(cards[0].textContent).toContain("Built-in included");
    expect(cards[0].textContent).not.toContain("plugin(s) required");

    // Second card: has 1 external plugin -> "1 plugin(s) required"
    expect(cards[1].textContent).toContain("1 plugin(s) required");
  });
});
