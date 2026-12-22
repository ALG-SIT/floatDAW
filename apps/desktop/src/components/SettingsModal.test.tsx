// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { readFileSync } from "node:fs";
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
        onChangeAi={async () => true}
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
      if (cmd === "ai_secret_source") return "missing";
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

  it("selects a Linux input period independently of output and explains when it applies", async () => {
    const platform = vi.spyOn(navigator, "platform", "get").mockReturnValue("Linux x86_64");
    const onChangeAudio = vi.fn();
    try {
      const renderAudio = async (current: AppSettings) => act(async () => root.render(
        <I18nProvider initialLanguage="en">
          <SettingsModal settings={current} outputDevices={outputDevices} inputDevices={inputDevices}
            initialTab="audio" onChangeLanguage={() => undefined} onChangeTerminology={() => undefined}
            onChangeTheme={() => undefined} onChangeAudio={onChangeAudio} onApplyAudio={() => undefined}
            onChangeAi={async () => true} onClose={() => undefined} />
        </I18nProvider>,
      ));
      await renderAudio(settings);
      const select = container.querySelector<HTMLSelectElement>("#settings-input-period")!;
      expect(select).not.toBeNull();
      expect(select.value).toBe("256");
      expect(Array.from(select.options, option => option.value)).toEqual(["256", "512", "1024"]);
      expect(container.textContent).toContain("next recording");
      await act(async () => {
        select.value = "512";
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(onChangeAudio).toHaveBeenLastCalledWith({ ...settings.audio, input_period_frames: 512 });
      await renderAudio({ ...settings, audio: { ...settings.audio, input_period_frames: 1024 } });
      expect(select.value).toBe("1024");
      for (const other of ["MacIntel", "Win32"]) {
        platform.mockReturnValue(other);
        await renderAudio(settings);
        expect(container.querySelector("#settings-input-period")).toBeNull();
      }
    } finally {
      platform.mockRestore();
    }
  });

  it("renders English labels with en language", () => {
    const html = renderServerString("en");
    expect(html).toContain("Settings");
    expect(html).toContain("General");
    expect(html).toContain("Audio");
    expect(html).toContain("Plugins");
    // 操作レベル: かんたん/詳細（旧「やさしい表現/専門表現」）。
    expect(html).toContain("Control level");
    expect(html).toContain("Easy");
    expect(html).toContain("Advanced");
    expect(html).not.toContain("Friendly (results)");
    expect(html).toContain('aria-modal="true"');
    expect(html).toContain('role="tablist"');
    expect(html).toContain("settings-modal-layout");
    expect(html).toContain("settings-content");
  });

  it("既定の楽器の行は詳細モードのときだけ出て、選択を通知する", async () => {
    const advanced = { ...settings, general: { ...settings.general, terminology_mode: "technical" as const } };
    expect(renderServerString("en")).not.toContain("settings-default-instrument");
    expect(renderServerString("en", { settings: advanced })).not.toContain("settings-default-instrument"); // コールバックが無ければ出さない
    const html = renderServerString("en", { settings: advanced, onChangeDefaultInstrument: () => undefined });
    expect(html).toContain('id="settings-default-instrument"');
    expect(html).toContain("None (empty track)");
    // 説明文（levelHelp）はかんたん・詳細のどちらでも出さない。
    expect(html).not.toContain("Easy shows hints");
    const advancedContext = renderToString(
      <I18nProvider initialLanguage="en" initialTerminologyMode="technical">
        <SettingsModal settings={advanced} outputDevices={outputDevices} inputDevices={inputDevices}
          onChangeLanguage={() => undefined} onChangeTerminology={() => undefined} onChangeTheme={() => undefined} onChangeAudio={() => undefined}
          onApplyAudio={() => undefined} onChangeAi={async () => true} onClose={() => undefined} />
      </I18nProvider>,
    );
    expect(advancedContext).not.toContain("Easy shows hints");

    const container = document.createElement("div");
    const root = createRoot(container);
    const onChangeDefaultInstrument = vi.fn();
    await act(async () => root.render(
      <I18nProvider initialLanguage="en" initialTerminologyMode="technical">
        <SettingsModal settings={{ ...advanced, general: { ...advanced.general, default_instrument: "float.synth" } }} outputDevices={outputDevices} inputDevices={inputDevices}
          onChangeLanguage={() => undefined} onChangeTerminology={() => undefined} onChangeTheme={() => undefined} onChangeAudio={() => undefined}
          onApplyAudio={() => undefined} onChangeAi={async () => true} onClose={() => undefined} onChangeDefaultInstrument={onChangeDefaultInstrument} />
      </I18nProvider>,
    ));
    const select = container.querySelector<HTMLSelectElement>("#settings-default-instrument")!;
    expect(select.value).toBe("float.synth");
    await act(async () => { select.value = "float.piano"; select.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(onChangeDefaultInstrument).toHaveBeenLastCalledWith("float.piano");
    await act(async () => { select.value = ""; select.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(onChangeDefaultInstrument).toHaveBeenLastCalledWith(null);
    await act(async () => root.unmount());
  });

  it("renders Japanese labels with ja language", () => {
    const html = renderServerString("ja");
    expect(html).toContain("設定");
    expect(html).toContain("一般");
    expect(html).toContain("オーディオ");
    expect(html).toContain("プラグイン");

    expect(html).toContain("操作レベル");
    expect(html).toContain("かんたん");
    expect(html).toContain("詳細");

    const audioHtml = renderServerString("ja", { initialTab: "audio" });
    expect(audioHtml).toContain("プロジェクトのサンプルレート");
  });

  it("shows loop-folder controls and routes the former ACP entry to AI Partner", () => {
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
    expect(idleHtml).toMatch(/<button type="button">再解析<\/button>/);
    // 解析欄は枠の入れ子なしの平らな設定行（ループの解析グループ1つだけ）
    expect(idleHtml).not.toContain("settings-loop-analysis");
    expect(idleHtml).not.toContain("settings-model-download");
    expect(idleHtml.match(/settings-group-surface/g)?.length).toBe(2);

    const aiHtml = renderServerString("en", { initialTab: "acp" });
    expect(aiHtml).toContain("settings-ai-panel");
    expect(aiHtml).toContain("ACP connections");
    for (const name of ["Codex", "Claude Agent", "Antigravity", "OpenCode"]) expect(aiHtml).toContain(name);
    expect(aiHtml).not.toContain("settings-acp-backend");
  });

  it("has no editing tab and keeps one fixed 900px shell on every tab", () => {
    const html = renderServerString("en", { initialTab: "general" });
    expect(html).not.toContain('data-tab="editing"');
    expect(html).not.toContain("settings-editor-snap");
    for (const tab of ["general", "audio", "plugins", "library", "ai", "integrations", "update"] as const) {
      const tabHtml = renderServerString("en", { initialTab: tab });
      expect(tabHtml, tab).not.toContain("settings-roomy");
    }
    const css = readFileSync(`${process.cwd()}/src/components/settings-modal.css`, "utf8");
    expect(css).toContain("width: min(900px, calc(100vw - 32px))");
    expect(css).not.toContain("1042px");
  });

  it("moved the metronome volume out of the audio tab and labels the terminology group correctly", () => {
    const audio = renderServerString("en", { initialTab: "audio" });
    expect(audio).not.toContain("Metronome volume");
    expect(audio).not.toContain("knob-body");
    const general = renderServerString("en", { initialTab: "general" });
    expect(general).not.toContain(">History<");
    expect(general).toContain("Display");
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
            onChangeAi={async () => true}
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
            onChangeAi={async () => true}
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
            onChangeAi={async () => true}
            onClose={() => undefined}
          />
        </I18nProvider>,
      );
    });

    const choices = Array.from(container.querySelectorAll<HTMLButtonElement>("#settings-theme button"));
    expect(choices.map(choice => choice.getAttribute("aria-pressed"))).toEqual(["false", "false", "true"]);
    act(() => choices[1].click());
    expect(onChangeTheme).toHaveBeenLastCalledWith("dark");
  });

  it("shows an error message when provided", () => {
    const html = renderServerString("en", { error: "boom" });
    expect(html).toContain("boom");
  });

  it("shows all providers in one settings page without model or consent fields", () => {
    const html = renderServerString("en", { initialTab: "ai", initialAiProvider: "open_ai" });
    expect(html).toContain("OpenAI API key");
    expect(html).not.toContain("Jev");
    expect(html).not.toContain("remembers");
    for (const name of ["ChatGPT", "Anthropic", "Gemini", "Ollama", "LM Studio", "ACP connections"]) expect(html).toContain(name);
    expect(html).not.toContain("settings-ai-model");
    expect(html).not.toContain("Cloud consent");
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
            onChangeAi={async () => true}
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
            onChangeAi={async () => true}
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
    const integrationsTab = container.querySelector("button[data-tab='integrations']") as HTMLButtonElement;

    generalTab.focus();
    expect(document.activeElement).toBe(generalTab);
    expect(generalTab.getAttribute("aria-selected")).toBe("true");

    // ArrowRight -> audio
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(audioTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(audioTab);

    mockInvoke.mockResolvedValueOnce({ current_version: "0.4.0", unavailable: "not_configured", offer: null });
    const updateTab = container.querySelector("button[data-tab='update']");
    await act(async () => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    });
    expect(updateTab?.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(updateTab);
    expect(container.querySelector("#settings-update-panel")?.textContent).toContain("Version 0.4.0");

    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    });
    expect(pluginsTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(pluginsTab);

    // End -> External Tool Integrations (last tab)
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
    });
    expect(integrationsTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(integrationsTab);

    // ArrowRight -> general (wrap around)
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(generalTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(generalTab);

    // ArrowLeft -> External Tool Integrations (wrap around)
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
    });
    expect(integrationsTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(integrationsTab);

    // ArrowUp -> AI Partner
    act(() => {
      tabList.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    });
    expect(aiTab.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(aiTab);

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
            onChangeAi={async () => true}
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
