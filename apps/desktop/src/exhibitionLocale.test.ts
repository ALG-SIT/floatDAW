import { describe, it, expect } from "vitest";
import { exhibitionLanguage, exhibitionStatusText, exhibitionText } from "./exhibitionLocale";
describe("exhibition locale", () => {
  it("limits the exhibition selection to Japanese and English", () => {
    expect(exhibitionLanguage("en")).toBe("en");
    expect(exhibitionLanguage("ja")).toBe("ja");
    expect(exhibitionLanguage("unrecognized")).toBe("ja");
  });
  it("describes finished demos without exposing a title or source filename", () => {
    for (const language of ["ja", "en"] as const) {
      const text = exhibitionStatusText(language, "complete", 0, true);
      expect(text?.[0]).toBe(exhibitionText[language].showcaseTitle);
      expect(JSON.stringify(text)).not.toMatch(/ClaudeVoc|floatproj/);
    }
    expect(exhibitionStatusText("en", "composing", 2, false)?.[0]).toBe("Adding a melody");
  });
});
