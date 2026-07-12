import { describe, expect, it } from "vitest";
import { en } from "./locales/en";
import { ja } from "./locales/ja";
import { formatMessage, resolveLanguage } from "./i18n";

describe("locale dictionaries", () => {
  it("ja and en have exactly the same key set", () => {
    expect(Object.keys(ja).sort()).toEqual(Object.keys(en).sort());
  });

  it("no dictionary value is empty", () => {
    for (const value of [...Object.values(en), ...Object.values(ja)]) {
      expect(value.length).toBeGreaterThan(0);
    }
  });
});

describe("resolveLanguage", () => {
  it("maps Japanese locales to ja and everything else to en", () => {
    expect(resolveLanguage("ja")).toBe("ja");
    expect(resolveLanguage("ja-JP")).toBe("ja");
    expect(resolveLanguage("en-US")).toBe("en");
    expect(resolveLanguage("de-DE")).toBe("en");
  });
});

describe("formatMessage", () => {
  it("interpolates placeholders", () => {
    expect(formatMessage("en", "recording.overflow", { count: 42 })).toBe("Input overflow: 42");
    expect(formatMessage("ja", "recording.overflow", { count: 42 })).toBe("入力オーバーフロー: 42");
  });

  it("switches language", () => {
    expect(formatMessage("en", "settings.title")).toBe("Settings");
    expect(formatMessage("ja", "settings.title")).toBe("設定");
  });
});
