import { afterEach, describe, expect, it, vi } from "vitest";
import { RealtimeParamPreview } from "./realtimeParamPreview";

afterEach(() => vi.useRealTimers());

describe("RealtimeParamPreview", () => {
  it("retires a deleted target without sending queued previews, commits or rollback", async () => {
    vi.useFakeTimers();
    const send = vi.fn(async () => {});
    const commit = vi.fn(async () => {});
    const preview = new RealtimeParamPreview<number>(send, 25);
    preview.push(1);
    preview.push(2);
    preview.dispose();
    await vi.advanceTimersByTimeAsync(100);
    preview.push(3);
    await preview.commit(commit);
    await preview.cancel(0, send);
    expect(send).not.toHaveBeenCalled();
    expect(commit).not.toHaveBeenCalled();
  });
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

  it("does not re-apply obsolete preview queued before cancel", async () => {
    vi.useFakeTimers();
    const sent: number[] = [];
    let deferredResolve: (() => void) | null = null;

    const preview = new RealtimeParamPreview<number>(async value => {
      sent.push(value);
      if (value === 1) {
        await new Promise<void>(res => {
          deferredResolve = res;
        });
      }
    }, 25);

    preview.push(1);
    await vi.advanceTimersByTimeAsync(0);
    expect(sent).toEqual([1]);

    await vi.advanceTimersByTimeAsync(5);
    preview.push(2);

    // Advance past throttle interval so dispatchPending() queues send(2) into inFlight chain
    await vi.advanceTimersByTimeAsync(25);

    const cancelPromise = preview.cancel(0, async v => { sent.push(v); });

    deferredResolve!();
    await cancelPromise;
    await vi.advanceTimersByTimeAsync(100);

    expect(sent).toEqual([1, 0]);
  });

  it("keeps queue and sends to at most latest pending when send is delayed", async () => {
    vi.useFakeTimers();
    const sent: number[] = [];
    let deferred1: (() => void) | null = null;

    const preview = new RealtimeParamPreview<number>(async value => {
      sent.push(value);
      if (value === 1) {
        await new Promise<void>(res => {
          deferred1 = res;
        });
      }
    }, 25);

    // Initial send
    preview.push(1);
    await vi.advanceTimersByTimeAsync(0);
    expect(sent).toEqual([1]);

    // Multiple pushes across throttle intervals while send(1) is still blocked
    await vi.advanceTimersByTimeAsync(30);
    preview.push(2);
    await vi.advanceTimersByTimeAsync(30);
    preview.push(3);
    await vi.advanceTimersByTimeAsync(30);
    preview.push(4);

    // While send(1) is still blocked, no further sends should have started
    expect(sent).toEqual([1]);

    // Resolve send(1)
    deferred1!();
    await vi.advanceTimersByTimeAsync(0);
    // After interval, only the latest value (4) should be sent, NOT 2 and 3
    await vi.advanceTimersByTimeAsync(50);
    expect(sent).toEqual([1, 4]);
  });

  it("throttles based on actual send start time", async () => {
    vi.useFakeTimers();
    const sent: number[] = [];
    const preview = new RealtimeParamPreview<number>(async value => {
      sent.push(value);
    }, 25);

    preview.push(1);
    await vi.advanceTimersByTimeAsync(0);
    expect(sent).toEqual([1]);

    // 10ms after first send start, push(2)
    await vi.advanceTimersByTimeAsync(10);
    preview.push(2);
    expect(sent).toEqual([1]);

    // at 24ms from start, not yet sent
    await vi.advanceTimersByTimeAsync(14);
    expect(sent).toEqual([1]);

    // at 25ms from start, interval elapsed -> send(2) fires
    await vi.advanceTimersByTimeAsync(1);
    expect(sent).toEqual([1, 2]);
  });

  it("flushes in-flight and pending before running commit", async () => {
    vi.useFakeTimers();
    const order: string[] = [];
    let deferred1: (() => void) | null = null;

    const preview = new RealtimeParamPreview<number>(async value => {
      order.push(`preview:${value}`);
      if (value === 1) {
        await new Promise<void>(res => {
          deferred1 = res;
        });
      }
    }, 25);

    preview.push(1);
    await vi.advanceTimersByTimeAsync(0);
    preview.push(2);

    let committed = false;
    const commitPromise = preview.commit(async () => {
      committed = true;
      order.push("commit");
    });

    expect(committed).toBe(false);
    expect(order).toEqual(["preview:1"]);

    // Resolve send(1)
    deferred1!();
    await commitPromise;

    expect(order).toEqual(["preview:1", "preview:2", "commit"]);
    expect(committed).toBe(true);
  });

  it("recovers from send rejection without deadlock or unhandled rejection", async () => {
    vi.useFakeTimers();
    const order: string[] = [];
    let shouldFail = true;

    const preview = new RealtimeParamPreview<number>(async value => {
      if (shouldFail && value === 1) {
        throw new Error("send failure");
      }
      order.push(`preview:${value}`);
    }, 25);

    preview.push(1);
    await vi.advanceTimersByTimeAsync(0);
    expect(order).toEqual([]);

    // Can still push new values
    shouldFail = false;
    await vi.advanceTimersByTimeAsync(25);
    preview.push(2);
    await vi.advanceTimersByTimeAsync(0);
    expect(order).toEqual(["preview:2"]);

    // Can still commit cleanly
    await preview.commit(async () => {
      order.push("commit");
    });
    expect(order).toEqual(["preview:2", "commit"]);
  });

  it("does not let restore overwrite a new gesture started during cancellation", async () => {
    vi.useFakeTimers();
    const sent: number[] = [];
    let deferred1: (() => void) | null = null;

    const preview = new RealtimeParamPreview<number>(async value => {
      sent.push(value);
      if (value === 1) {
        await new Promise<void>(res => {
          deferred1 = res;
        });
      }
    }, 25);

    preview.push(1);
    await vi.advanceTimersByTimeAsync(0);
    expect(sent).toEqual([1]);

    // Start cancellation with restore value 0 while send(1) is in-flight
    const cancelPromise = preview.cancel(0, async v => { sent.push(v); });

    // Since send(1) is in-flight, cancel must wait for it before sending restore
    expect(sent).toEqual([1]);

    // A new gesture starts immediately while cancellation is waiting for in-flight send
    preview.push(10);
    await vi.advanceTimersByTimeAsync(5);
    preview.push(20);

    // Resolve in-flight send(1)
    deferred1!();
    await cancelPromise;
    expect(sent).toEqual([1, 0]);

    // Next gesture values fire after cancellation, without restore overwriting them
    await vi.advanceTimersByTimeAsync(25);
    expect(sent).toEqual([1, 0, 20]);
  });
});


describe("preview flush under continued input", () => {
  it("flushes the latest value arriving while the trailing request is pending", async () => {
    vi.useFakeTimers();
    let releaseTrailing!: () => void;
    const order: (number | string)[] = [];
    const preview = new RealtimeParamPreview<number>(async value => {
      order.push(value);
      if (value === 2) await new Promise<void>(resolve => { releaseTrailing = resolve; });
    });
    preview.push(1);
    await vi.advanceTimersByTimeAsync(0);
    preview.push(2);
    const commit = preview.commit(async () => { order.push("commit"); });
    await vi.advanceTimersByTimeAsync(0);
    preview.push(3);
    releaseTrailing();
    await commit;
    expect(order).toEqual([1, 2, 3, "commit"]);
  });
});
