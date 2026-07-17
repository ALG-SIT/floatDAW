import { describe, expect, it, vi } from "vitest";
import { startRafLoop, type FrameScheduler } from "./rafLoop";

describe("startRafLoop", () => {
  it("keeps exactly one frame outstanding instead of multiplying callbacks", () => {
    const queue: FrameRequestCallback[] = [];
    let nextId = 1;
    const scheduler: FrameScheduler = {
      request: (callback) => {
        queue.push(callback);
        return nextId++;
      },
      cancel: vi.fn(),
    };
    const step = vi.fn();

    const stop = startRafLoop(step, scheduler);
    expect(queue).toHaveLength(1);

    for (let frame = 0; frame < 100; frame += 1) {
      const callback = queue.shift();
      expect(callback).toBeDefined();
      callback!(frame);
      expect(queue).toHaveLength(1);
    }

    expect(step).toHaveBeenCalledTimes(100);
    stop();
    expect(scheduler.cancel).toHaveBeenCalledTimes(1);
  });
});
