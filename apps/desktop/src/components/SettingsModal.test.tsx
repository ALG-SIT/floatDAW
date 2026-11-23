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
    partner_reasoning: false,
  },
};

const outputDevices = [
  { id: "dev-1", name: "Studio Interface", is_default_output: true, max_output_channels: 4 },
  { id: "dev-2", name: "Built-in Output", is_default_output: false, max_output_channels: 2 },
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
        onChangeTheme={() => undefined}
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
  it("shows mono and stereo output choices and a one-based channel", () => {
    const html = renderServerString("en", { initialTab: "audio" });
    expect(html).toContain('id="settings-output-mode"');
    expect(html).toContain('value="mono"');
    expect(html).toContain('id="settings-output-channel"');
    expect(html).toContain('1–2');
    expect(html).toContain('3–4');
    expect(html).not.toContain('4–5');
  });
  it("lists only channels on the selected or default device", () => {
    const mono = renderServerString("en", {
      initialTab: "audio",
      settings: { ...settings, audio: { ...settings.audio, output_device: null, master_output: { mode: "mono", first_channel: 1 } } },
    });
    expect(mono).toContain('<option value="4">4</option>');
    expect(mono).not.toContain('<option value="5">5</option>');
    const stereo = renderServerString("en", {
      initialTab: "audio",
      settings: { ...settings, audio: { ...settings.audio, output_device: "dev-2" } },
    });
    expect(stereo).toContain('1–2');
    expect(stereo).not.toContain('2–3');
    const unknown = renderServerString("en", { initialTab: "audio", outputDevices: [] });
    expect(unknown).toContain('id="settings-output-channel" disabled');
  });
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
    localStorage.clear();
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
            scan_id: 1,
            pass_index: 1, remaining_bundles: 0, stop_reason: null, catalog_revision: 1,
            discovered: 1,
            stage: null,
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
    localStorage.clear();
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
    expect(html).toContain("settings-modal-layout");
    expect(html).toContain("settings-content");
  });

  it("renders Japanese labels with ja language", () => {
    const html = renderServerString("ja");
    expect(html).toContain("設定");
    expect(html).toContain("一般");
    expect(html).toContain("オーディオ");
    expect(html).toContain("プラグイン");

    const audioHtml = renderServerString("ja", { initialTab: "audio" });
    expect(audioHtml).toContain("プロジェクトのサンプルレート");
  });

  it("shows loop-folder and ACP controls in their settings sections", () => {
    const html = renderServerString("en", {
      settings: { ...settings, library: { loop_folders: ["/Volumes/Samples/Loops"] } },
      initialTab: "library",
      onAddLoopFolder: () => undefined,
      onRemoveLoopFolder: () => undefined,
    });
    expect(html).toContain("/Volumes/Samples/Loops");
    expect(html).toContain("Remove folder");
    expect(html).not.toContain("loop-library-folders");

    const analysisHtml = renderServerString("ja", {
      settings: { ...settings, library: { loop_folders: ["/Volumes/Samples/Loops"] } },
      initialTab: "library",
      loopIndexStatus: { indexing: true, total: 10, embedded: 4, last_error: null, retry_pending: false, vectorization: { total: 10, processed: 3, embedded: 4, failed: 0, phase: "analyzing", phase_total: 10, phase_done: 3 } },
      onReanalyzeLoops: async () => undefined,
    });
    expect(analysisHtml).toContain("ループの解析");
    expect(analysisHtml).toContain("ループを解析中: 3 / 10（30%）");
    // A running analysis cannot be restarted until it finishes.
    expect(analysisHtml).toMatch(/<button type="button" disabled="">解析中…<\/button>/);
    const idleHtml = renderServerString("ja", {
      settings: { ...settings, library: { loop_folders: ["/Volumes/Samples/Loops"] } },
      initialTab: "library",
      loopIndexStatus: { indexing: false, total: 10, embedded: 9, last_error: null, retry_pending: false },
      onReanalyzeLoops: async () => undefined,
    });
    expect(idleHtml).toContain("10件中9件を解析済み");
    expect(idleHtml).toMatch(/<button type="button">ループを再解析<\/button>/);

    const acpHtml = renderServerString("en", { initialTab: "acp", partnerBackend: "claude" });
    expect(acpHtml).toContain("settings-acp-backend");
    expect(acpHtml).toContain('value="claude" selected');
    expect(acpHtml).toContain('<option value="antigravity">Antigravity ACP</option>');
    expect(acpHtml).toContain('<option value="opencode">OpenCode ACP</option>');

    const antigravityHtml = renderServerString("en", { initialTab: "acp", partnerBackend: "antigravity" });
    expect(antigravityHtml).toContain('value="antigravity" selected');
    expect(antigravityHtml).toContain("Antigravity");

    const opencodeHtml = renderServerString("en", { initialTab: "acp", partnerBackend: "opencode" });
    expect(opencodeHtml).toContain('value="opencode" selected');
    expect(opencodeHtml).toContain("OpenCode");
  });

  it("stores the preferred ACP backend when the host does not provide a controller", async () => {
    let changedBackend: import("../acp").PartnerBackend | undefined;
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={settings}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            initialTab="acp"
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeTheme={() => undefined}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
            onChangePartnerBackend={(b) => { changedBackend = b; }}
          />
        </I18nProvider>,
      );
    });
    const backend = container.querySelector<HTMLSelectElement>("#settings-acp-backend");
    if (!backend) throw new Error("ACP backend setting was not rendered");
    await act(async () => {
      backend.value = "claude";
      backend.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(localStorage.getItem("floatdaw.partnerBackend")).toBe("claude");
    expect(changedBackend).toBe("claude");

    await act(async () => {
      backend.value = "antigravity";
      backend.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(localStorage.getItem("floatdaw.partnerBackend")).toBe("antigravity");
    expect(changedBackend).toBe("antigravity");

    await act(async () => {
      backend.value = "opencode";
      backend.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(localStorage.getItem("floatdaw.partnerBackend")).toBe("opencode");
    expect(changedBackend).toBe("opencode");
  });

  it("exposes persistent snap and playhead-follow defaults in the editing tab", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={settings}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            initialTab="editing"
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeTheme={() => undefined}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );
    });

    const snapMode = container.querySelector<HTMLSelectElement>("#settings-editor-snap");
    const followPlayhead = container.querySelector<HTMLInputElement>("#settings-follow-playhead");
    expect(snapMode?.value).toBe("auto");
    expect(snapMode?.options.length).toBe(13);
    expect(followPlayhead?.checked).toBe(true);

    act(() => {
      snapMode!.value = "1/16";
      snapMode!.dispatchEvent(new Event("change", { bubbles: true }));
    });
    act(() => followPlayhead!.click());
    expect(localStorage.getItem("float-snap-mode")).toBe("1/16");
    expect(localStorage.getItem("float-follow-playhead")).toBe("false");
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

  it("keeps long audio device labels inside the keyboard-scrollable settings region across tabs", async () => {
    const longDeviceName = `Interface ${"Studio Monitor ".repeat(18)}`;
    const longDevices = [
      { id: "long-device", name: longDeviceName, is_default_output: true, max_output_channels: 2 },
    ];

    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={settings}
            outputDevices={longDevices}
            inputDevices={[{ id: "long-input", name: longDeviceName, is_default: true }]}
            initialTab="audio"
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeTheme={() => undefined}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );
    });

    const contentRegion = container.querySelector<HTMLElement>(".settings-content");
    expect(contentRegion?.getAttribute("role")).toBe("region");
    expect(contentRegion?.tabIndex).toBe(0);
    expect(contentRegion?.querySelector("#settings-audio-panel")).not.toBeNull();
    expect(contentRegion?.querySelector("#settings-output-device option[value='long-device']")?.textContent)
      .toContain(longDeviceName);

    await act(async () => {
      container.querySelector<HTMLButtonElement>("button[data-tab='ai']")?.click();
    });
    expect(container.querySelector(".settings-content")).toBe(contentRegion);
    expect(contentRegion?.querySelector("#settings-ai-panel")).not.toBeNull();
    expect(contentRegion?.querySelector("#settings-audio-panel")).toBeNull();
  });

  it("labels empty sample rate as Project sample rate, preserves System Default on other options, and serializes unset as None", async () => {
    const onChangeAudio = vi.fn();

    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={{
              ...settings,
              audio: { ...settings.audio, sample_rate: null },
            }}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            actualSampleRate={48000}
            actualBufferSize={256}
            initialTab="audio"
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeTheme={() => undefined}
            onChangeAudio={onChangeAudio}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );
    });

    const sampleRateSelect = container.querySelector("#settings-sample-rate") as HTMLSelectElement;
    expect(sampleRateSelect).toBeTruthy();
    expect(sampleRateSelect.value).toBe("");

    // Sample rate empty option is "Project sample rate" (not "System Default")
    const sampleRateEmptyOption = sampleRateSelect.querySelector("option[value='']") as HTMLOptionElement;
    expect(sampleRateEmptyOption).toBeTruthy();
    expect(sampleRateEmptyOption.textContent).toBe("Project sample rate");
    const sampleRateOptions = Array.from(sampleRateSelect.options).map((opt) => opt.textContent);
    expect(sampleRateOptions).not.toContain("System Default");

    // Other audio controls still use "System Default" for empty options
    const outputDeviceSelect = container.querySelector("#settings-output-device") as HTMLSelectElement;
    const outputEmptyOption = outputDeviceSelect.querySelector("option[value='']") as HTMLOptionElement;
    expect(outputEmptyOption.textContent).toBe("System Default");

    const outputMode = container.querySelector("#settings-output-mode") as HTMLSelectElement;
    act(() => {
      outputMode.value = "mono";
      outputMode.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(onChangeAudio).toHaveBeenLastCalledWith(expect.objectContaining({
      master_output: { mode: "mono", first_channel: 1 },
    }));


    const bufferSizeSelect = container.querySelector("#settings-buffer-size") as HTMLSelectElement;
    const bufferEmptyOption = bufferSizeSelect.querySelector("option[value='']") as HTMLOptionElement;
    expect(bufferEmptyOption.textContent).toBe("System Default");

    const inputDeviceSelect = container.querySelector("#settings-default-input") as HTMLSelectElement;
    const inputEmptyOption = inputDeviceSelect.querySelector("option[value='']") as HTMLOptionElement;
    expect(inputEmptyOption.textContent).toBe("System Default");

    // Selecting a concrete rate emits numeric value
    act(() => {
      sampleRateSelect.value = "96000";
      sampleRateSelect.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(onChangeAudio).toHaveBeenLastCalledWith(
      expect.objectContaining({ sample_rate: 96000 }),
    );

    // Selecting Project sample rate emits null (Rust None)
    act(() => {
      sampleRateSelect.value = "";
      sampleRateSelect.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(onChangeAudio).toHaveBeenLastCalledWith(
      expect.objectContaining({ sample_rate: null }),
    );
  });

  it("offers system/light/dark appearance, defaulting old settings to system", () => {
    const onChangeTheme = vi.fn();
    act(() => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={settings}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeTheme={onChangeTheme}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );
    });

    const themeSelect = container.querySelector("#settings-theme") as HTMLSelectElement;
    expect(themeSelect).toBeTruthy();
    expect(themeSelect.value).toBe("system");
    expect(Array.from(themeSelect.options).map((option) => option.value)).toEqual(["system", "light", "dark"]);

    act(() => {
      themeSelect.value = "dark";
      themeSelect.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(onChangeTheme).toHaveBeenLastCalledWith("dark");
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
    expect(html).not.toContain("settings-jev-endpoint");
    expect(html).toContain("settings-jev-secret");
    // Gemini always talks to Google's official endpoint, so there is no address to configure.
    expect(html).not.toContain("settings-ai-endpoint");
    expect(html).toContain("settings-ai-secret");
    expect(html).toContain("Audio, files, and project contents are not sent.");
  });

  it("saves the Partner reasoning toggle through onChangeAi", async () => {
    const onChangeAi = vi.fn();
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal
            settings={{ ...settings, ai: { ...settings.ai!, provider: "gemini", model: "m" } }}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            actualSampleRate={48000}
            actualBufferSize={256}
            initialTab="ai"
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeTheme={() => undefined}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={onChangeAi}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );
    });
    const row = Array.from(container.querySelectorAll("label.settings-check-row")).find((l) =>
      l.textContent?.includes("Let the Partner think"),
    );
    expect(row).toBeTruthy();
    const box = row!.querySelector("input") as HTMLInputElement;
    await act(async () => box.click());
    expect(onChangeAi).toHaveBeenCalledWith(expect.objectContaining({ partner_reasoning: true }));
  });

  it("shows ChatGPT plan without an endpoint or API secret and keeps cloud consent", () => {
    const html = renderServerString("en", {
      initialTab: "ai",
      settings: { ...settings, ai: { ...settings.ai!, provider: "chatgpt_plan" } },
    });
    expect(html).toContain("ChatGPT plan");
    expect(html).toContain("OpenAI over HTTPS");
    expect(html).not.toContain("settings-ai-endpoint");
    expect(html).not.toContain("settings-ai-secret");
  });

  it("shows an endpoint but no credential for a local Ollama server", () => {
    const html = renderServerString("en", {
      initialTab: "ai",
      settings: { ...settings, ai: { ...settings.ai!, provider: "ollama", endpoint: "http://127.0.0.1:11434" } },
    });
    expect(html).toContain("settings-ai-endpoint");
    expect(html).not.toContain("settings-ai-secret");
  });

  it("remembers each AI provider's endpoint and model within the session when switching providers", async () => {
    const onChangeAi = vi.fn();
    const render = async (ai: NonNullable<AppSettings["ai"]>) => {
      await act(async () => {
        root.render(
          <I18nProvider initialLanguage="en">
            <SettingsModal
              settings={{ ...settings, ai }}
              outputDevices={outputDevices}
              inputDevices={inputDevices}
              actualSampleRate={48000}
              actualBufferSize={256}
              initialTab="ai"
              onChangeLanguage={() => undefined}
              onChangeTerminology={() => undefined}
              onChangeTheme={() => undefined}
              onChangeAudio={() => undefined}
              onApplyAudio={() => undefined}
              onChangeAi={onChangeAi}
              onClose={() => undefined}
            />
          </I18nProvider>,
        );
      });
    };
    const base = settings.ai!;
    const selectProvider = async (value: string) => {
      const select = container.querySelector("#settings-ai-provider") as HTMLSelectElement;
      await act(async () => {
        select.value = value;
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
      return onChangeAi.mock.calls.at(-1)?.[0];
    };

    await render({ ...base, provider: "ollama", endpoint: "http://gpu-box:11434", model: "llama3" });

    // Leaving ollama for an unseen provider uses that provider's default endpoint and an empty model.
    expect(await selectProvider("gemini")).toMatchObject({ provider: "gemini", endpoint: null, model: "" });
    await render({ ...base, provider: "gemini", endpoint: "", model: "gemini-test" });

    // Switching back restores the ollama endpoint and model that were in use.
    expect(await selectProvider("ollama")).toMatchObject({
      provider: "ollama",
      endpoint: "http://gpu-box:11434",
      model: "llama3",
    });
    await render({ ...base, provider: "ollama", endpoint: "http://gpu-box:11434", model: "llama3" });

    // A provider never seen in this session still gets its default endpoint.
    expect(await selectProvider("lm_studio")).toMatchObject({
      provider: "lm_studio",
      endpoint: "http://127.0.0.1:1234",
      model: "",
    });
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
            onChangeTheme={() => undefined}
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
            onChangeTheme={() => undefined}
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
    const editingTab = container.querySelector("button[data-tab='editing']") as HTMLButtonElement;
    const pluginsTab = container.querySelector("button[data-tab='plugins']") as HTMLButtonElement;
    const aiTab = container.querySelector("button[data-tab='ai']") as HTMLButtonElement;
    const acpTab = container.querySelector("button[data-tab='acp']") as HTMLButtonElement;

    generalTab.focus();
    expect(document.activeElement).toBe(generalTab);
    expect(generalTab.getAttribute("aria-selected")).toBe("true");

    // ArrowRight -> audio
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(audioTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(audioTab);

    // ArrowDown -> editing
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    });
    expect(editingTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(editingTab);

    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    });
    expect(pluginsTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(pluginsTab);

    // End -> ACP (last tab)
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
    });
    expect(acpTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(acpTab);

    // ArrowRight -> general (wrap around)
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(generalTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(generalTab);

    // ArrowLeft -> ACP (wrap around)
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
    });
    expect(acpTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(acpTab);

    // ArrowUp -> library
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    });
    const libraryTab = container.querySelector("button[data-tab='library']") as HTMLButtonElement;
    expect(libraryTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(libraryTab);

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
            onChangeTheme={() => undefined}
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
});
