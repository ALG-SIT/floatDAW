// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import SettingsModal from "./SettingsModal";
import { I18nProvider } from "../i18n";
import type { AppSettings } from "../types";

// Configure React 19 act environment
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

const settings: AppSettings = {
  general: { language: "en", terminology_mode: "friendly" },
  audio: {
    output_device: "dev-1",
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
  },
};

const outputDevices = [
  { id: "dev-1", name: "Studio Interface", is_default_output: true },
  { id: "dev-2", name: "Built-in Output", is_default_output: false },
];

const inputDevices = [{ id: "in-1", name: "Mic In", is_default: true }];

function renderServerString(language: "en" | "ja", extra?: Partial<React.ComponentProps<typeof SettingsModal>>) {
  return renderToString(
    <I18nProvider initialLanguage={language}>
      <SettingsModal
        settings={settings}
        outputDevices={outputDevices}
        inputDevices={inputDevices}
        actualSampleRate={48000}
        actualBufferSize={256}
        onChangeLanguage={() => undefined}
        onChangeTerminology={() => undefined}
        onChangeAudio={() => undefined}
        onApplyAudio={() => undefined}
        onChangeAi={() => undefined}
        onClose={() => undefined}
        {...extra}
      />
    </I18nProvider>,
  );
}

describe("SettingsModal", () => {
  it("keeps automation-only recording sources out of device preferences", () => {
    const html = renderServerString("en", {
      initialTab: "audio",
      inputDevices: [...inputDevices,
        { id: "midi-inject", name: "Injected MIDI", is_default: false },
        { id: "file:<path>", name: "WAV test fixture", is_default: false },
      ],
    });
    expect(html).toContain("Mic In");
    expect(html).not.toContain("Injected MIDI");
    expect(html).not.toContain("WAV test fixture");
  });
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    mockInvoke.mockReset();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "ai_secret_source" || cmd === "jev_secret_source") return "missing";
      if (cmd === "get_plugin_catalog") {
        return {
          plugins: [
            {
              id: "vst3:FabFilter Pro-Q 3",
              backend: "vst3",
              name: "Pro-Q 3",
              role: "effect",
              available: true,
              enabled: true,
              bundle_path: "/Library/Audio/Plug-Ins/VST3/Pro-Q 3.vst3",
            },
          ],
          status: {
            phase: "ready",
            scan_id: null,
            discovered: 1,
            error: null,
          },
        };
      }
      return null;
    });
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
  });

  it("renders English labels with en language", () => {
    const html = renderServerString("en");
    expect(html).toContain("Settings");
    expect(html).toContain("General");
    expect(html).toContain("Audio");
    expect(html).toContain("Plugins");
    expect(html).toContain("Friendly (results)");
    expect(html).toContain('aria-modal="true"');
    expect(html).toContain('role="tablist"');
  });

  it("renders Japanese labels with ja language", () => {
    const html = renderServerString("ja");
    expect(html).toContain("設定");
    expect(html).toContain("一般");
    expect(html).toContain("オーディオ");
    expect(html).toContain("プラグイン");
  });

  it("lists output devices and marks the default", () => {
    const html = renderServerString("en", { initialTab: "audio" });
    expect(html).toContain("Studio Interface");
    expect(html).toContain("(Default)");
    expect(html).not.toContain("★");
    expect(html).toContain("Built-in Output");
  });

  it("shows the actual stream values", () => {
    const html = renderServerString("en", { initialTab: "audio" });
    expect(html).toContain("48000");
    expect(html).toContain("256");
  });

  it("shows an error message when provided", () => {
    const html = renderServerString("en", { error: "boom" });
    expect(html).toContain("boom");
  });

  it("shows Jev routing controls after an answer provider is configured", () => {
    const html = renderServerString("en", {
      initialTab: "ai",
      settings: {
        ...settings,
        ai: {
          ...settings.ai!,
          provider: "gemini",
          model: "gemini-test",
          jev_enabled: true,
        },
      },
    });
    expect(html).toContain("Use Jev for ambiguous requests");
    expect(html).toContain("settings-jev-endpoint");
    expect(html).toContain("settings-jev-secret");
    expect(html).toContain("Audio, files, and project contents are not sent.");
  });

  it("renders plugins tab when initialTab is plugins", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={settings}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            actualSampleRate={48000}
            actualBufferSize={256}
            initialTab="plugins"
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );
    });

    const pluginsTab = container.querySelector("button[data-tab='plugins']");
    expect(pluginsTab?.getAttribute("aria-selected")).toBe("true");

    const pluginSection = container.querySelector("#settings-plugins-panel");
    expect(pluginSection).toBeTruthy();
    expect(pluginSection?.getAttribute("role")).toBe("tabpanel");
  });

  it("supports keyboard navigation across tabs (ArrowRight/Left/Up/Down, Home, End)", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={settings}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            actualSampleRate={48000}
            actualBufferSize={256}
            initialTab="general"
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );
    });

    const tabList = container.querySelector("[role='tablist']") as HTMLElement;
    expect(tabList).toBeTruthy();

    const generalTab = container.querySelector("button[data-tab='general']") as HTMLButtonElement;
    const audioTab = container.querySelector("button[data-tab='audio']") as HTMLButtonElement;
    const pluginsTab = container.querySelector("button[data-tab='plugins']") as HTMLButtonElement;
    const aiTab = container.querySelector("button[data-tab='ai']") as HTMLButtonElement;

    generalTab.focus();
    expect(document.activeElement).toBe(generalTab);
    expect(generalTab.getAttribute("aria-selected")).toBe("true");

    // ArrowRight -> audio
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(audioTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(audioTab);

    // ArrowDown -> plugins
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    });
    expect(pluginsTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(pluginsTab);

    // End -> ai
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
    });
    expect(aiTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(aiTab);

    // ArrowRight -> general (wrap around)
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(generalTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(generalTab);

    // ArrowLeft -> ai (wrap around)
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
    });
    expect(aiTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(aiTab);

    // ArrowUp -> plugins
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    });
    expect(pluginsTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(pluginsTab);

    // Home -> general
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "Home", bubbles: true }));
    });
    expect(generalTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(generalTab);
  });

  it("restores focus to trigger element on close", async () => {
    const triggerButton = document.createElement("button");
    triggerButton.id = "settings-trigger-btn";
    document.body.appendChild(triggerButton);
    triggerButton.focus();
    expect(document.activeElement).toBe(triggerButton);

    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={settings}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            actualSampleRate={48000}
            actualBufferSize={256}
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );
    });

    // Active tab in dialog should have received focus
    expect(document.activeElement).not.toBe(triggerButton);

    // Unmount modal (simulating close)
    act(() => {
      root.unmount();
    });

    // Focus restored to trigger element
    expect(document.activeElement).toBe(triggerButton);
    triggerButton.remove();
  });

  it("does not let a stale ai_secret_source reply for a previous provider overwrite the current one", async () => {
    // Two `ai_secret_source` calls are in flight (one per provider); the
    // second (current) provider's reply arrives first, the first (stale)
    // provider's reply arrives after. The stale one must not win.
    const resolvers: Record<string, (value: string) => void> = {};
    mockInvoke.mockImplementation((cmd: string, args?: { provider?: string }) => {
      if (cmd === "ai_secret_source") {
        return new Promise((resolve) => {
          resolvers[args!.provider!] = resolve;
        });
      }
      if (cmd === "jev_secret_source") return Promise.resolve("missing");
      return Promise.resolve(null);
    });

    const renderWithProvider = (provider: "ollama" | "gemini") =>
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={{ ...settings, ai: { ...settings.ai!, provider } }}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            actualSampleRate={48000}
            actualBufferSize={256}
            initialTab="ai"
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );

    await act(async () => {
      renderWithProvider("ollama");
    });
    await act(async () => {
      renderWithProvider("gemini");
    });

    // Current provider's ("gemini") reply arrives first, reporting a saved secret.
    await act(async () => {
      resolvers["gemini"]("keychain");
    });
    // The stale ("ollama") request's reply arrives late, reporting no secret.
    await act(async () => {
      resolvers["ollama"]("missing");
    });

    const secretInput = container.querySelector<HTMLInputElement>("#settings-ai-secret");
    // Must still reflect gemini's "keychain" result, not be clobbered back to "missing"
    // by the late-arriving reply for the provider that is no longer selected.
    expect(secretInput?.placeholder).toBe("•••••••• (registered)");
    expect(container.querySelector("button.danger")).toBeTruthy();
  });
});
