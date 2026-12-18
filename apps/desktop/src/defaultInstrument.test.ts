import { describe, expect, it } from "vitest";
import { EASY_MODE_DEFAULT_INSTRUMENT, resolveDefaultInstrument } from "./defaultInstrument";

describe("resolveDefaultInstrument", () => {
  it("かんたんは設定にかかわらずピアノ", () => {
    expect(EASY_MODE_DEFAULT_INSTRUMENT).toBe("float.piano");
    expect(resolveDefaultInstrument("friendly", undefined)).toBe("float.piano");
    expect(resolveDefaultInstrument("friendly", "float.synth")).toBe("float.piano");
  });
  it("詳細は未設定・空・null・未知IDで「なし」", () => {
    for (const value of [undefined, null, "", "float.nonexistent"]) expect(resolveDefaultInstrument("technical", value)).toBeNull();
  });
  it("詳細は内蔵楽器の設定値をそのまま返す", () => {
    expect(resolveDefaultInstrument("technical", "float.synth")).toBe("float.synth");
    expect(resolveDefaultInstrument("technical", "float.sampler")).toBe("float.sampler");
  });
});
