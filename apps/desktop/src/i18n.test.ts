import { describe, expect, it } from "vitest";
import { en } from "./locales/en";
import type { MessageKey } from "./locales/en";
import { LANGUAGE_OPTIONS, dictionaryFor, formatMessage, resolveLanguage } from "./i18n";

const placeholders = (message: string) => [...message.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();

describe("locale dictionaries", () => {
  const enKeys = Object.keys(en).sort();

  it("offers all 16 supported languages exactly once", () => {
    const codes = LANGUAGE_OPTIONS.map((option) => option.code);
    expect(new Set(codes).size).toBe(16);
    expect(codes).toEqual([
      "en", "fr", "ja", "ko", "pt", "es", "da", "nl", "de", "it", "nb", "sv", "tr", "vi", "zh-Hans", "zh-Hant",
    ]);
  });

  for (const { code } of LANGUAGE_OPTIONS) {
    describe(code, () => {
      const dictionary = dictionaryFor(code);

      it("has exactly the English key set", () => {
        expect(Object.keys(dictionary).sort()).toEqual(enKeys);
      });

      it("has no empty values", () => {
        for (const [key, value] of Object.entries(dictionary)) {
          expect(value.trim().length, key).toBeGreaterThan(0);
        }
      });

      it("keeps the English placeholders in every message", () => {
        for (const key of enKeys as MessageKey[]) {
          expect(placeholders(dictionary[key]), key).toEqual(placeholders(en[key]));
        }
      });

      it("translates every undo and redo confirmation message", () => {
        expect(dictionary["history.confirmUndo"]).not.toEqual(dictionary["history.confirmRedo"]);
        if (code === "en") return;
        for (const key of [
          "history.confirmUndo", "history.confirmRedo", "history.moveConfirmationRequired",
          "history.moveStateUnavailable", "history.targetRevision",
        ] as const) {
          expect(dictionary[key], key).not.toEqual(en[key]);
        }
      });

      it("is translated rather than copied from English", () => {
        if (code === "en") return;
        const same = (enKeys as MessageKey[]).filter((key) => dictionary[key] === en[key]);
        // Brand names, units and DAW terms (MIDI, EQ, Pan, …) legitimately match English.
        expect(same.length / enKeys.length).toBeLessThan(0.2);
      });
    });
  }
});

describe("resolveLanguage", () => {
  it("maps OS and stored locales to supported languages and everything else to en", () => {
    const cases: Array<[string, string]> = [
      ["ja", "ja"], ["ja-JP", "ja"], ["ko-KR", "ko"], ["de-DE", "de"], ["en-US", "en"],
      ["fr-FR", "fr"], ["fr_CA.UTF-8", "fr"], ["pt-BR", "pt"], ["pt-PT", "pt"], ["es-419", "es"],
      ["da-DK", "da"], ["nl-BE", "nl"], ["it-IT", "it"], ["nb-NO", "nb"], ["nn-NO", "nb"], ["no", "nb"],
      ["sv-SE", "sv"], ["tr-TR", "tr"], ["vi-VN", "vi"],
      ["zh", "zh-Hans"], ["zh-CN", "zh-Hans"], ["zh-Hans", "zh-Hans"], ["zh-SG", "zh-Hans"],
      ["zh-TW", "zh-Hant"], ["zh-HK", "zh-Hant"], ["zh_MO", "zh-Hant"], ["zh-Hant", "zh-Hant"], ["zh-Hant-TW", "zh-Hant"],
      ["ru-RU", "en"], ["", "en"],
    ];
    for (const [locale, expected] of cases) {
      expect(resolveLanguage(locale), locale).toBe(expected);
    }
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
    expect(formatMessage("fr", "settings.title")).toBe("Réglages");
    expect(formatMessage("zh-Hans", "settings.title")).toBe("设置");
    expect(formatMessage("zh-Hant", "settings.title")).toBe("設定");
  });
});
