import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { physicalEn } from "../../locales/en";
import { physicalJa } from "../../locales/ja";

const root = new URL("../../../../../", import.meta.url);
const source = (path: string) => readFileSync(new URL(path, root), "utf8");
const registry = source("crates/float-dsp/src/physical/mod.rs");
const cases = source("crates/float-dsp/tests/support/mod.rs");
const entries = [...registry.matchAll(/(\w+),\s*\w+,\s*"(float\.\w+)",\s*"([^"]+)",\s*\d+;/g)];

describe("physical instrument locales", () => {
  it("keeps the complete catalog in presentation order", () => {
    expect(entries.map((entry) => entry[3])).toEqual([
      "Float Piano", "Float Electric Piano", "Float Pluck", "Float Bowed Strings",
      "Float Winds", "Float Brass", "Float Mallets",
    ]);
  });
  for (const [language, labels] of Object.entries({ en: physicalEn, ja: physicalJa })) {
    it(`labels every registered instrument, parameter and model in ${language}`, () => {
      const catalog: Record<string, string> = labels;
      for (const [, module, id] of entries) {
        expect(catalog[`physical.${id}.name`], id).toBeTruthy();
        const text = source(`crates/float-dsp/src/physical/${module}.rs`);
        const ids = new Set([
          ...[...text.matchAll(/id:\s*"(\w+)"/g)].map((match) => match[1]),
          ...[...text.matchAll(/^\s*\(?"(\w+)",\s*"[^"]+",/gm)].map((match) => match[1]),
        ]);
        expect(ids.size, id).toBeGreaterThan(0);
        for (const parameter of ids) {
          const label = catalog[`physical.parameter.${parameter}`];
          expect(label, `${id}/${parameter}`).toBeTruthy();
          expect(label).not.toBe(parameter);
        }
        const models = [...cases.matchAll(new RegExp(`id: "${id}",\\s*model: (\\d+)`, "g"))].map((match) => Number(match[1]));
        expect(models.length, id).toBeGreaterThan(0);
        for (let model = 0; model <= Math.max(...models); model++) {
          expect(catalog[`physical.${id}.${model}`], `${id}/${model}`).toBeTruthy();
        }
      }
    });
  }
});
