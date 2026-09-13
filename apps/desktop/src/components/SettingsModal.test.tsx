import { describe, expect, it } from "vitest";
import React from "react";
import { renderToString } from "react-dom/server";
import SettingsModal from "./SettingsModal";
import { I18nProvider } from "../i18n";
import type { AppSettings } from "../types";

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
  },
};

const outputDevices = [
  { id: "dev-1", name: "Studio Interface", is_default_output: true },
  { id: "dev-2", name: "Built-in Output", is_default_output: false },
];

const inputDevices = [{ id: "in-1", name: "Mic In", is_default: true }];

function render(language: "en" | "ja", extra?: Partial<React.ComponentProps<typeof SettingsModal>>) {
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
  it("renders English labels with en language", () => {
    const html = render("en");
    expect(html).toContain("Settings");
    expect(html).toContain("General");
    expect(html).toContain("Audio");
    expect(html).toContain("Friendly (results)");
    expect(html).toContain('aria-modal="true"');
    expect(html).toContain('role="tablist"');
  });

  it("renders Japanese labels with ja language", () => {
    const html = render("ja");
    expect(html).toContain("設定");
    expect(html).toContain("一般");
    expect(html).toContain("オーディオ");
  });

  it("lists output devices and marks the default", () => {
    const html = render("en", { initialTab: "audio" });
    expect(html).toContain("Studio Interface");
    expect(html).toContain("(Default)");
    expect(html).not.toContain("★");
    expect(html).toContain("Built-in Output");
  });

  it("shows the actual stream values", () => {
    const html = render("en", { initialTab: "audio" });
    expect(html).toContain("48000");
    expect(html).toContain("256");
  });

  it("shows an error message when provided", () => {
    const html = render("en", { error: "boom" });
    expect(html).toContain("boom");
  });
});
