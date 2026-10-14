import { afterEach, describe, expect, it, vi } from "vitest";
import { AuditionScheduler } from "./auditionScheduler";

describe("AuditionScheduler", () => {
  afterEach(() => vi.useRealTimers());

  it("releases the active same-pitch voice before retriggering it", () => {
    vi.useFakeTimers();
    const send = vi.fn();
    const scheduler = new AuditionScheduler(send);
    scheduler.audition("instrument", 60, 90);
    vi.advanceTimersByTime(120);
    scheduler.audition("instrument", 60, 100);
    vi.advanceTimersByTime(100);
    expect(send.mock.calls).toEqual([
      ["instrument", 60, 90],
      ["instrument", 60, 0],
      ["instrument", 60, 100],
    ]);
    vi.advanceTimersByTime(80);
    expect(send.mock.calls.at(-1)).toEqual(["instrument", 60, 0]);
  });

  it("releases outstanding audition notes when disposed", () => {
    vi.useFakeTimers();
    const send = vi.fn();
    const scheduler = new AuditionScheduler(send);
    scheduler.audition("instrument", 60, 90);
    scheduler.audition("instrument", 64, 90);
    scheduler.dispose();
    vi.advanceTimersByTime(200);
    expect(send.mock.calls).toEqual([
      ["instrument", 60, 90], ["instrument", 64, 90], ["instrument", 60, 0], ["instrument", 64, 0],
    ]);
  });
});
