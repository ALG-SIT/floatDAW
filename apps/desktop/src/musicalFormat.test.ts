import { describe, expect, it } from "vitest";
import {
  TICKS_PER_QUARTER,
  formatMusicalTick,
  formatTickDuration,
  formatTickPosition,
} from "./renderer";

describe("musical position formatting", () => {
  it("scales canonical ticks to a 960 PPQ display pulse", () => {
    expect(formatMusicalTick(0)).toBe("000");
    expect(formatMusicalTick(TICKS_PER_QUARTER / 2)).toBe("480");
    expect(formatMusicalTick(TICKS_PER_QUARTER - 1)).toBe("959");
    // Rounding never spills into the next beat.
    expect(formatMusicalTick(TICKS_PER_QUARTER)).toBe("959");
  });

  it("formats absolute ticks as 1-based bar.beat.pulse in 4/4", () => {
    expect(formatTickPosition(0)).toBe("1.1.000");
    expect(formatTickPosition(TICKS_PER_QUARTER)).toBe("1.2.000");
    expect(formatTickPosition(4 * TICKS_PER_QUARTER)).toBe("2.1.000");
    expect(formatTickPosition(5 * TICKS_PER_QUARTER + TICKS_PER_QUARTER / 4)).toBe("2.2.240");
  });

  it("formats tick durations in beats", () => {
    expect(formatTickDuration(8 * TICKS_PER_QUARTER)).toBe("8.000 beats");
    expect(formatTickDuration(TICKS_PER_QUARTER / 2)).toBe("0.500 beats");
  });
});
