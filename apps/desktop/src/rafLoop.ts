export interface FrameScheduler {
  request: (callback: FrameRequestCallback) => number;
  cancel: (frameId: number) => void;
}

const browserFrameScheduler: FrameScheduler = {
  request: (callback) => requestAnimationFrame(callback),
  cancel: (frameId) => cancelAnimationFrame(frameId),
};

/**
 * Runs one callback per animation frame while keeping exactly one outstanding
 * request. This invariant prevents an accidental exponential render fan-out.
 */
export function startRafLoop(
  step: FrameRequestCallback,
  scheduler: FrameScheduler = browserFrameScheduler,
): () => void {
  let active = true;
  let frameId = 0;

  const frame: FrameRequestCallback = (timestamp) => {
    if (!active) return;
    step(timestamp);
    if (active) frameId = scheduler.request(frame);
  };

  frameId = scheduler.request(frame);
  return () => {
    if (!active) return;
    active = false;
    scheduler.cancel(frameId);
  };
}

/** Schedules exactly one paint and returns a cancellation function. */
export function scheduleRaf(
  step: FrameRequestCallback,
  scheduler: FrameScheduler = browserFrameScheduler,
): () => void {
  let active = true;
  const frameId = scheduler.request((timestamp) => {
    if (!active) return;
    active = false;
    step(timestamp);
  });
  return () => {
    if (!active) return;
    active = false;
    scheduler.cancel(frameId);
  };
}
