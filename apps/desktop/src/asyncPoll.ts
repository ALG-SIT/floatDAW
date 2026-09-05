export interface AsyncPollOptions<T> {
  intervalMs: number;
  enabled?: boolean;
  onSuccess: (data: T) => void;
  onError?: (error: unknown) => void;
}

export interface AsyncPollHandle {
  stop: () => void;
}

/**
 * Executes an async polling task sequentially with guaranteed delay between runs.
 * - Always runs once initially (even if enabled is false)
 * - Guarantees at most 1 in-flight execution at any time
 * - Schedules the next execution only after the current run completes (resolve or reject)
 * - Discards callbacks and prevents re-scheduling if stopped or superseded
 */
export function startAsyncPoll<T>(
  fn: () => Promise<T>,
  options: AsyncPollOptions<T>,
): AsyncPollHandle {
  let stopped = false;
  let timerId: ReturnType<typeof setTimeout> | null = null;
  let currentRequestId = 0;

  const scheduleNext = () => {
    if (stopped || !options.enabled) return;
    timerId = setTimeout(() => {
      timerId = null;
      void runPoll();
    }, options.intervalMs);
  };

  const runPoll = async () => {
    if (stopped) return;
    const requestId = ++currentRequestId;

    try {
      const result = await fn();
      if (stopped || requestId !== currentRequestId) {
        return;
      }
      options.onSuccess(result);
    } catch (error) {
      if (stopped || requestId !== currentRequestId) {
        return;
      }
      options.onError?.(error);
    } finally {
      if (!stopped && requestId === currentRequestId) {
        scheduleNext();
      }
    }
  };

  // Initial poll execution (guaranteed at least once)
  void runPoll();

  return {
    stop: () => {
      stopped = true;
      if (timerId !== null) {
        clearTimeout(timerId);
        timerId = null;
      }
    },
  };
}
