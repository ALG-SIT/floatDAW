import { describe, expect, it } from "vitest";
import { en } from "./locales/en";
import { ja } from "./locales/ja";
import { ko } from "./locales/ko";
import { de } from "./locales/de";
import { formatMessage, resolveLanguage } from "./i18n";

describe("locale dictionaries", () => {
  it("ja, ko, de and en have exactly the same key set", () => {
    const enKeys = Object.keys(en).sort();
    expect(Object.keys(ja).sort()).toEqual(enKeys);
    expect(Object.keys(ko).sort()).toEqual(enKeys);
    expect(Object.keys(de).sort()).toEqual(enKeys);
  });

  it("no dictionary value is empty", () => {
    const allValues = [
      ...Object.values(en),
      ...Object.values(ja),
      ...Object.values(ko),
      ...Object.values(de),
    ];
    for (const value of allValues) {
      expect(value.length).toBeGreaterThan(0);
    }
  });
});

describe("resolveLanguage", () => {
  it("maps supported locales to respective codes and everything else to en", () => {
    expect(resolveLanguage("ja")).toBe("ja");
    expect(resolveLanguage("ja-JP")).toBe("ja");
    expect(resolveLanguage("ko")).toBe("ko");
    expect(resolveLanguage("ko-KR")).toBe("ko");
    expect(resolveLanguage("de")).toBe("de");
    expect(resolveLanguage("de-DE")).toBe("de");
    expect(resolveLanguage("en-US")).toBe("en");
    expect(resolveLanguage("fr-FR")).toBe("en");
  });
});

describe("formatMessage", () => {
  it("interpolates placeholders", () => {
    expect(formatMessage("en", "recording.overflow", { count: 42 })).toBe("Input overflow: 42");
    expect(formatMessage("ja", "recording.overflow", { count: 42 })).toBe("入力オーバーフロー: 42");
    expect(formatMessage("ko", "recording.overflow", { count: 42 })).toBe("입력 오버플로우: 42");
    expect(formatMessage("de", "recording.overflow", { count: 42 })).toBe("Eingangsüberlauf: 42");
  });

  it("switches language", () => {
    expect(formatMessage("en", "settings.title")).toBe("Settings");
    expect(formatMessage("ja", "settings.title")).toBe("設定");
    expect(formatMessage("ko", "settings.title")).toBe("설정");
    expect(formatMessage("de", "settings.title")).toBe("Einstellungen");
  });
});
