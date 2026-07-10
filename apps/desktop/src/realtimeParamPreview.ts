export interface TrailingPreview<T> {
  push(value: T): void;
  flush(): Promise<void>;
  cancel(): void;
}

/** Leading + trailing throttle whose flush participates in commit ordering. */
export function createTrailingPreview<T>(
  send: (value: T) => Promise<unknown>,
  intervalMs = 25,
): TrailingPreview<T> {
  let timer: ReturnType<typeof setTimeout> | null = null;
  let pending: T | undefined;
  let inFlight = Promise.resolve();
  let lastSentAt = Number.NEGATIVE_INFINITY;

  const dispatch = (value: T) => {
    lastSentAt = Date.now();
    inFlight = inFlight
      .catch(() => undefined)
      .then(() => send(value))
      .then(() => undefined, () => undefined);
    return inFlight;
  };
  const dispatchPending = () => {
    timer = null;
    if (pending !== undefined) {
      const value = pending;
      pending = undefined;
      void dispatch(value);
    }
  };

  return {
    push(value) {
      const elapsed = Date.now() - lastSentAt;
      if (timer === null && elapsed >= intervalMs) {
        void dispatch(value);
        return;
      }
      pending = value;
      if (timer === null) {
        timer = setTimeout(dispatchPending, Math.max(0, intervalMs - elapsed));
      }
    },
    async flush() {
      if (timer !== null) clearTimeout(timer);
      timer = null;
      if (pending !== undefined) {
        const value = pending;
        pending = undefined;
        await dispatch(value);
      } else {
        await inFlight;
      }
    },
    cancel() {
      if (timer !== null) clearTimeout(timer);
      timer = null;
      pending = undefined;
    },
  };
}

export class RealtimeParamPreview<T> {
  private readonly throttled: TrailingPreview<T>;

  constructor(send: (value: T) => Promise<unknown>, intervalMs = 25) {
    this.throttled = createTrailingPreview(send, intervalMs);
  }

  push(value: T) {
    this.throttled.push(value);
  }

  async commit(commit: () => Promise<unknown>) {
    await this.throttled.flush();
    await commit();
    this.throttled.cancel();
  }

  async cancel(revert: T, send: (value: T) => Promise<unknown>) {
    this.throttled.cancel();
    await send(revert);
  }
}
