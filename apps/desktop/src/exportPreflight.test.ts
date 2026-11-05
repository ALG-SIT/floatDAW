import { describe, expect, it } from "vitest";
import { exportPreflight } from "./exportPreflight";
import { LANGUAGE_OPTIONS, dictionaryFor, formatMessage } from "./i18n";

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
  it.each(LANGUAGE_OPTIONS.filter(({ code }) => code !== "en"))(
    "translates all preflight messages for $code",
    ({ code }) => {
      for (const key of ["export.preflightPath", "export.preflightTail", "export.preflightLoop"] as const) {
        const message = dictionaryFor(code)[key];
        expect(message.trim().length, key).toBeGreaterThan(0);
        expect(message, key).not.toBe(formatMessage("en", key));
        expect(formatMessage(code, key), key).toBe(message);
      }
    },
  );
});
