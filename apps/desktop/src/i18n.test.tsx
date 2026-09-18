// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider, useI18n } from "./i18n";
import type { AppSettings } from "./types";

// Configure React 19 act environment
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

function Consumer({ onLanguageChange }: { onLanguageChange?: (lang: string) => void }) {
  const { language, setLanguage, t } = useI18n();
  return (
    <div>
      <span data-testid="current-lang">{language}</span>
      <span data-testid="sample-text">{t("app.save")}</span>
      <button
        data-testid="switch-to-ja"
        onClick={() => {
          setLanguage("ja");
          onLanguageChange?.("ja");
        }}
      >
        Set JA
      </button>
      <button
        data-testid="switch-to-de"
        onClick={() => {
          setLanguage("de");
          onLanguageChange?.("de");
        }}
      >
        Set DE
      </button>
    </div>
  );
}

describe("I18nProvider", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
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
  });

  it("loads language from get_app_settings on boot when initialLanguage is omitted", async () => {
    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_app_settings") {
        return {
          general: { language: "de", terminology_mode: "friendly" },
        } as Partial<AppSettings>;
      }
      return null;
    });

    await act(async () => {
      root.render(
        <I18nProvider>
          <Consumer />
        </I18nProvider>,
      );
    });

    expect(mockInvoke).toHaveBeenCalledWith("get_app_settings");
    expect(container.querySelector("[data-testid='current-lang']")?.textContent).toBe("de");
  });

  it("does not call get_app_settings when initialLanguage is explicitly supplied", async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <Consumer />
        </I18nProvider>,
      );
    });

    expect(mockInvoke).not.toHaveBeenCalledWith("get_app_settings");
    expect(container.querySelector("[data-testid='current-lang']")?.textContent).toBe("en");
  });

  it("protects user language selection from being overwritten by later get_app_settings resolution", async () => {
    let resolveSettings: (value: any) => void;
    const settingsPromise = new Promise((resolve) => {
      resolveSettings = resolve;
    });

    mockInvoke.mockImplementation(async (cmd) => {
      if (cmd === "get_app_settings") {
        return settingsPromise;
      }
      return null;
    });

    await act(async () => {
      root.render(
        <I18nProvider>
          <Consumer />
        </I18nProvider>,
      );
    });

    // User explicitly changes language to DE while settings request is in flight
    const btn = container.querySelector("[data-testid='switch-to-de']") as HTMLButtonElement;
    await act(async () => {
      btn.click();
    });
    expect(container.querySelector("[data-testid='current-lang']")?.textContent).toBe("de");

    // Later, backend resolves with "ja"
    await act(async () => {
      resolveSettings!({
        general: { language: "ja", terminology_mode: "friendly" },
      });
    });

    // User selection ("de") must be preserved, not overwritten by "ja"
    expect(container.querySelector("[data-testid='current-lang']")?.textContent).toBe("de");
  });
});
