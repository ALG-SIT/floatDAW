import { describe, expect, it, vi } from "vitest";
import { scheduleRaf, startRafLoop, type FrameScheduler } from "./rafLoop";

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

describe("scheduleRaf", () => {
  it("paints once and does not leave a perpetual animation loop", () => {
    const queue: FrameRequestCallback[] = [];
    const scheduler: FrameScheduler = {
      request: (callback) => {
        queue.push(callback);
        return 1;
      },
      cancel: vi.fn(),
    };
    const step = vi.fn();

    const cancel = scheduleRaf(step, scheduler);
    expect(queue).toHaveLength(1);
    queue.shift()!(0);
    expect(step).toHaveBeenCalledTimes(1);
    expect(queue).toHaveLength(0);
    cancel();
    expect(scheduler.cancel).not.toHaveBeenCalled();
  });
});
