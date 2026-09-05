import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { startAsyncPoll } from "./asyncPoll";

describe("startAsyncPoll", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  const flushPromises = async () => {
    await Promise.resolve();
    await Promise.resolve();
  };

  it("always runs once initially even when enabled is false", async () => {
    let callCount = 0;
    const fn = vi.fn().mockImplementation(async () => {
      callCount++;
      return "result";
    });
    const onSuccess = vi.fn();

    const handle = startAsyncPoll(fn, {
      intervalMs: 100,
      enabled: false,
      onSuccess,
    });

    await flushPromises();

    expect(callCount).toBe(1);
    expect(onSuccess).toHaveBeenCalledWith("result");

    // Advance time by 500ms - no further polls should occur
    await vi.advanceTimersByTimeAsync(500);
    expect(callCount).toBe(1);

    handle.stop();
  });

  it("does not trigger concurrent polls while fn is in-flight (handles slow promises)", async () => {
    let activeInFlight = 0;
    let maxConcurrent = 0;
    let totalCalls = 0;

    const fn = vi.fn().mockImplementation(async () => {
      totalCalls++;
      activeInFlight++;
      maxConcurrent = Math.max(maxConcurrent, activeInFlight);

      // Simulate a slow 350ms response
      await new Promise((resolve) => setTimeout(resolve, 350));

      activeInFlight--;
      return totalCalls;
    });

    const onSuccess = vi.fn();
    const handle = startAsyncPoll(fn, {
      intervalMs: 100,
      enabled: true,
      onSuccess,
    });

    // Advance through 2200ms:
    // t=0: call 1 starts
    // t=350: call 1 finishes
    // t=450: call 2 starts
    // t=800: call 2 finishes
    // t=900: call 3 starts
    // t=1250: call 3 finishes
    // t=1350: call 4 starts
    // t=1700: call 4 finishes
    // t=1800: call 5 starts
    // t=2150: call 5 finishes
    // Under setInterval(100ms), 2100ms would spawn 21+ calls and up to 4 concurrent.
    // Under startAsyncPoll, maxConcurrent is guaranteed to be 1.
    await vi.advanceTimersByTimeAsync(2200);

    expect(maxConcurrent).toBe(1);
    expect(activeInFlight).toBe(0);
    expect(totalCalls).toBe(5);

    handle.stop();
  });

  it("schedules next poll only after previous poll completes", async () => {
    const timestamps: number[] = [];
    const fn = vi.fn().mockImplementation(async () => {
      timestamps.push(Date.now());
      // Work takes 50ms
      await new Promise((resolve) => setTimeout(resolve, 50));
      return "ok";
    });

    const handle = startAsyncPoll(fn, {
      intervalMs: 100,
      enabled: true,
      onSuccess: vi.fn(),
    });

    // Initial call at t=0, resolves at t=50. Next scheduled at t=50+100=150.
    await vi.advanceTimersByTimeAsync(50);
    expect(timestamps.length).toBe(1);

    // At t=140, next call should not have happened yet
    await vi.advanceTimersByTimeAsync(90);
    expect(timestamps.length).toBe(1);

    // At t=150, next call should start
    await vi.advanceTimersByTimeAsync(10);
    expect(timestamps.length).toBe(2);

    handle.stop();
  });

  it("stops polling and discards in-flight callback on stop", async () => {
    let resolvePromise!: (val: string) => void;
    const slowPromise = new Promise<string>((resolve) => {
      resolvePromise = resolve;
    });

    const fn = vi.fn().mockReturnValue(slowPromise);
    const onSuccess = vi.fn();

    const handle = startAsyncPoll(fn, {
      intervalMs: 100,
      enabled: true,
      onSuccess,
    });

    expect(fn).toHaveBeenCalledTimes(1);

    // Stop while in-flight
    handle.stop();

    // Now resolve the promise
    resolvePromise("finished-late");
    await flushPromises();

    // onSuccess should NOT be called
    expect(onSuccess).not.toHaveBeenCalled();

    // Advance time - no next poll should be scheduled
    await vi.advanceTimersByTimeAsync(500);
    expect(fn).toHaveBeenCalledTimes(1);
  });

  it("handles rejected promises gracefully and continues polling if enabled", async () => {
    let callCount = 0;
    const onError = vi.fn();
    const fn = vi.fn().mockImplementation(async () => {
      callCount++;
      if (callCount === 1) {
        throw new Error("Network / IPC failure");
      }
      return "recovered";
    });

    const onSuccess = vi.fn();
    const handle = startAsyncPoll(fn, {
      intervalMs: 100,
      enabled: true,
      onSuccess,
      onError,
    });

    // Initial call fails
    await flushPromises();
    expect(onError).toHaveBeenCalledTimes(1);
    expect(onSuccess).not.toHaveBeenCalled();

    // Wait 100ms for next poll
    await vi.advanceTimersByTimeAsync(100);
    await flushPromises();
    expect(callCount).toBe(2);
    expect(onSuccess).toHaveBeenCalledWith("recovered");

    handle.stop();
  });

  it("proves naive setInterval causes IPC duplication under 350ms delay, unlike startAsyncPoll", async () => {
    let naiveConcurrent = 0;
    let naiveMaxConcurrent = 0;
    let naiveCalls = 0;

    const naivePoll = async () => {
      naiveCalls++;
      naiveConcurrent++;
      naiveMaxConcurrent = Math.max(naiveMaxConcurrent, naiveConcurrent);
      await new Promise((resolve) => setTimeout(resolve, 350));
      naiveConcurrent--;
    };

    // Simulate old setInterval pattern from App.tsx
    const timer = setInterval(() => {
      void naivePoll();
    }, 100);

    await vi.advanceTimersByTimeAsync(2100);
    clearInterval(timer);

    // Old behavior spawned 21 calls with concurrent executions up to 4
    expect(naiveCalls).toBeGreaterThanOrEqual(20);
    expect(naiveMaxConcurrent).toBeGreaterThan(1);
  });
});
