import { describe, expect, it } from "vitest";
import { velocityColor } from "./velocityColor";

describe("velocityColor", () => {
  it("maps low to cool and high to warm colors with interpolation", () => {
    expect(velocityColor(0)).toBe("rgb(55, 120, 190)");
    expect(velocityColor(64)).toBe("rgb(230, 196, 55)");
    expect(velocityColor(127)).toBe("rgb(225, 65, 45)");
    expect(velocityColor(32)).toBe("rgb(68, 165, 125)");
  });
  it("clamps values at MIDI boundaries", () => {
    expect(velocityColor(-1)).toBe(velocityColor(0));
    expect(velocityColor(128)).toBe(velocityColor(127));
  });
});
