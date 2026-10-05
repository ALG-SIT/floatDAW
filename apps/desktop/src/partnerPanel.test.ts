import { describe, expect, it } from "vitest";
import appSource from "./App.tsx?raw";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { en } from "./locales/en";
import { ja } from "./locales/ja";

const css = readFileSync(resolve(__dirname, "styles.css"), "utf8");

const keys = [
  "partner.evidenceLabel", "partner.evidenceFact", "partner.evidenceInference", "partner.evidenceAdvice",
  "partner.repairTitle", "partner.repairRetry", "partner.generationStages", "partner.snapshot", "partner.clipWarning",
];

describe("AI partner panel layout regressions", () => {
  it("has no layout-shifting fullscreen overlay", () => {
    expect(appSource).not.toContain("partnerFullScreen");
    expect(css).not.toContain("partner-fullscreen");
  });

  it("does not use raw colour keywords or hard-coded English in the partner panel", () => {
    expect(appSource).not.toMatch(/"green"|"red"/);
    expect(appSource).not.toContain("Proposed render clips at");
    expect(appSource).not.toContain("Proposal needs repair");
  });

  it("defines new partner strings in en and ja", () => {
    for (const key of keys) {
      expect((en as Record<string, string>)[key], key).toBeTruthy();
      expect((ja as Record<string, string>)[key], key).toBeTruthy();
    }
  });

  it("insets the partner panel so focus rings are not clipped", () => {
    expect(css).toMatch(/\.partner-panel \{[^}]*padding: 3px/s);
  });
});
