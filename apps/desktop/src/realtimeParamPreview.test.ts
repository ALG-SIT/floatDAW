import { afterEach, describe, expect, it, vi } from "vitest";
import { RealtimeParamPreview } from "./realtimeParamPreview";

afterEach(() => vi.useRealTimers());

describe("RealtimeParamPreview", () => {
  it("throttles drag updates with a trailing value", async () => {
    vi.useFakeTimers();
    const sent: number[] = [];
    const preview = new RealtimeParamPreview<number>(async value => { sent.push(value); }, 25);
    preview.push(1);
    preview.push(2);
    preview.push(3);
    expect(sent).toEqual([]);
    await vi.advanceTimersByTimeAsync(0);
    expect(sent).toEqual([1]);
    await vi.advanceTimersByTimeAsync(25);
    expect(sent).toEqual([1, 3]);
  });

  it("flushes preview before commit and cancels trailing work after commit", async () => {
    vi.useFakeTimers();
    const order: string[] = [];
    const preview = new RealtimeParamPreview<number>(async value => { order.push(`preview:${value}`); }, 25);
    preview.push(1);
    preview.push(2);
    await vi.advanceTimersByTimeAsync(0);
    await preview.commit(async () => { order.push("commit"); });
    await vi.advanceTimersByTimeAsync(100);
    expect(order).toEqual(["preview:1", "preview:2", "commit"]);
  });

  it("cancels pending work before restoring the committed value", async () => {
    vi.useFakeTimers();
    const order: string[] = [];
    const send = async (value: number) => { order.push(`preview:${value}`); };
    const preview = new RealtimeParamPreview<number>(send, 25);
    preview.push(1);
    preview.push(2);
    await vi.advanceTimersByTimeAsync(0);
    await preview.cancel(0, send);
    await vi.advanceTimersByTimeAsync(100);
    expect(order).toEqual(["preview:1", "preview:0"]);
  });
});
