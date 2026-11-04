import { describe, expect, it } from "vitest";
import { exportPreflight } from "./exportPreflight";
import { dictionaryFor, formatMessage } from "./i18n";

const config = { output_path: " mix ", range_kind: "all" as const, tail_seconds: 2 };
describe("export preflight", () => {
  it.each(["", " \t\n "])("rejects empty/whitespace output %j", output_path => {
    expect(exportPreflight({ ...config, output_path })).toContain("export.preflightPath");
  });
  it("does not modify valid filenames", () => {
    expect(exportPreflight(config)).toEqual([]);
    expect(config.output_path).toBe(" mix ");
  });
  it.each([NaN, Infinity, -Infinity, -0.1, 120.1])("rejects invalid tail %s", tail_seconds => {
    expect(exportPreflight({ ...config, tail_seconds })).toContain("export.preflightTail");
  });
  it.each([0, 0.1, 120])("accepts tail %s", tail_seconds => {
    expect(exportPreflight({ ...config, tail_seconds })).toEqual([]);
  });
  it("requires a range only for loop export, not whole-project export", () => {
    expect(exportPreflight(config)).toEqual([]);
    expect(exportPreflight({ ...config, range_kind: "loop" })).toContain("export.preflightLoop");
    expect(exportPreflight({ ...config, range_kind: "loop" }, { loop_start: 10, loop_end: 20 })).toEqual([]);
  });
  it("uses Japanese translations and the existing English fallback for other locales", () => {
    for (const key of ["export.preflightPath", "export.preflightTail", "export.preflightLoop"] as const) {
      expect(formatMessage("ja", key)).not.toBe(formatMessage("en", key));
      expect(dictionaryFor("fr")[key]).toBe(formatMessage("en", key));
    }
  });
});
