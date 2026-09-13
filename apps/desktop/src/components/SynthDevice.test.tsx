// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SynthDevice, SYNTH_DEFAULTS, SYNTH_PRESETS } from "./SynthDevice";
import { I18nProvider } from "../i18n";

// Configure React 19 act environment
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

describe("SynthDevice", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
  });

  it("renders waveform radio choices and commits selected waveform index", async () => {
    const onCommitParam = vi.fn();
    const onApplyPreset = vi.fn();

    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SynthDevice
            params={{ ...SYNTH_DEFAULTS, waveform: 0 }} // Sine
            onCommitParam={onCommitParam}
            onApplyPreset={onApplyPreset}
          />
        </I18nProvider>,
      );
    });

    // Waveforms: Sine, Triangle, Saw, Square
    const buttons = container.querySelectorAll(".synth-waveforms button[role='radio']");
    expect(buttons.length).toBe(4);

    expect(buttons[0]?.textContent).toBe("Sine");
    expect(buttons[0]?.getAttribute("aria-checked")).toBe("true");

    expect(buttons[2]?.textContent).toBe("Saw");
    expect(buttons[2]?.getAttribute("aria-checked")).toBe("false");

    // Click Saw (index 2)
    await act(async () => {
      (buttons[2] as HTMLButtonElement).click();
    });

    expect(onCommitParam).toHaveBeenCalledWith("waveform", 2);
  });

  it("renders preset buttons and invokes onApplyPreset", async () => {
    const onCommitParam = vi.fn();
    const onApplyPreset = vi.fn();

    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <SynthDevice
            params={SYNTH_DEFAULTS}
            onCommitParam={onCommitParam}
            onApplyPreset={onApplyPreset}
          />
        </I18nProvider>,
      );
    });

    const presetButtons = container.querySelectorAll(".synth-presets button");
    expect(presetButtons.length).toBe(SYNTH_PRESETS.length);

    // Click first preset (Lead)
    await act(async () => {
      (presetButtons[0] as HTMLButtonElement).click();
    });

    expect(onApplyPreset).toHaveBeenCalledWith(SYNTH_PRESETS[0]);
  });

  it("renders localized labels in Japanese", async () => {
    const onCommitParam = vi.fn();

    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="ja">
          <SynthDevice
            params={SYNTH_DEFAULTS}
            onCommitParam={onCommitParam}
          />
        </I18nProvider>,
      );
    });

    // Waveform labels in ja: サイン, 三角波, ノコギリ波, 矩形波
    expect(container.textContent).toContain("サイン");
    expect(container.textContent).toContain("三角波");
    expect(container.textContent).toContain("ノコギリ波");
    expect(container.textContent).toContain("矩形波");

    // Control labels in ja: アタック, ディケイ, サステイン, リリース, カットオフ
    expect(container.textContent).toContain("アタック");
    expect(container.textContent).toContain("ディケイ");
    expect(container.textContent).toContain("サステイン");
    expect(container.textContent).toContain("リリース");
    expect(container.textContent).toContain("カットオフ");
  });
});
