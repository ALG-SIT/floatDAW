// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  THEME_CHANGE_EVENT,
  applyThemePreference,
  currentResolvedTheme,
  installTheme,
  parseThemePreference,
  resolveTheme,
} from "./theme";
import { timelinePalette } from "./WebGL2Renderer";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => {
    throw new Error("backend unavailable");
  }),
}));

type Listener = (event: { matches: boolean }) => void;

function mockSystemDark(initial: boolean) {
  const listeners = new Set<Listener>();
  const media = {
    matches: initial,
    addEventListener: (_: string, listener: Listener) => listeners.add(listener),
    removeEventListener: (_: string, listener: Listener) => listeners.delete(listener),
  };
  window.matchMedia = vi.fn(() => media) as unknown as typeof window.matchMedia;
  return {
    set(dark: boolean) {
      media.matches = dark;
      for (const listener of listeners) listener({ matches: dark });
    },
  };
}

describe("theme", () => {
  let dispose: () => void = () => {};

  beforeEach(() => {
    localStorage.clear();
    delete document.documentElement.dataset.theme;
  });

  afterEach(() => dispose());

  it("parses unknown values as system and resolves against the OS", () => {
    expect(parseThemePreference("dark")).toBe("dark");
    expect(parseThemePreference(undefined)).toBe("system");
    expect(parseThemePreference("sepia")).toBe("system");
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("system", false)).toBe("light");
    expect(resolveTheme("light", true)).toBe("light");
    expect(resolveTheme("dark", false)).toBe("dark");
  });

  it("follows the OS appearance while the preference is system", () => {
    const system = mockSystemDark(false);
    dispose = installTheme();
    expect(currentResolvedTheme()).toBe("light");

    const changes: string[] = [];
    const onChange = (event: Event) => changes.push((event as CustomEvent<string>).detail);
    window.addEventListener(THEME_CHANGE_EVENT, onChange);
    system.set(true);
    expect(document.documentElement.dataset.theme).toBe("dark");
    system.set(false);
    expect(document.documentElement.dataset.theme).toBe("light");
    window.removeEventListener(THEME_CHANGE_EVENT, onChange);
    expect(changes).toEqual(["dark", "light"]);
  });

  it("lets an explicit preference override the OS and caches it for the next launch", () => {
    const system = mockSystemDark(true);
    dispose = installTheme();
    expect(currentResolvedTheme()).toBe("dark");

    applyThemePreference("light");
    expect(currentResolvedTheme()).toBe("light");
    system.set(true);
    expect(currentResolvedTheme()).toBe("light");
    expect(localStorage.getItem("float-theme-preference")).toBe("light");

    dispose();
    delete document.documentElement.dataset.theme;
    dispose = installTheme();
    expect(currentResolvedTheme()).toBe("light");
  });

  it("syncs a preference changed in another window", () => {
    mockSystemDark(false);
    dispose = installTheme();
    window.dispatchEvent(new StorageEvent("storage", { key: "float-theme-preference", newValue: "dark" }));
    expect(currentResolvedTheme()).toBe("dark");
  });

  it("gives the timeline canvas a dark palette in dark mode", () => {
    const light = timelinePalette("light");
    const dark = timelinePalette("dark");
    const luminance = ([r, g, b]: readonly number[]) => 0.2126 * r + 0.7152 * g + 0.0722 * b;
    expect(luminance(light.laneBg)).toBeGreaterThan(0.8);
    expect(luminance(dark.laneBg)).toBeLessThan(0.2);
    // Waveforms must contrast with lanes in both themes.
    expect(luminance(dark.waveform)).toBeGreaterThan(luminance(dark.laneBg) + 0.5);
    expect(luminance(light.waveform)).toBeLessThan(luminance(light.laneBg) - 0.5);
  });
});
