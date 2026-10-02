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
  let pending: { value: T } | null = null;
  let inFlight: Promise<void> | null = null;
  let lastSentAt = Number.NEGATIVE_INFINITY;
  let isFlushing = false;

  const dispatch = (value: T): Promise<void> => {
    lastSentAt = Date.now();
    const currentPromise = Promise.resolve()
      .then(() => send(value))
      .then(
        () => undefined,
        () => undefined,
      )
      .finally(() => {
        if (inFlight === currentPromise) {
          inFlight = null;
        }
        checkPending();
      });

    inFlight = currentPromise;
    return currentPromise;
  };

  const checkPending = () => {
    if (isFlushing) {
      return;
    }
    if (timer !== null || pending === null || inFlight !== null) {
      return;
    }
    const elapsed = Date.now() - lastSentAt;
    if (elapsed >= intervalMs) {
      const next = pending.value;
      pending = null;
      void dispatch(next);
    } else {
      const wait = Math.max(0, intervalMs - elapsed);
      timer = setTimeout(() => {
        timer = null;
        checkPending();
      }, wait);
    }
  };

  return {
    push(value: T) {
      pending = { value };
      checkPending();
    },
    async flush() {
      isFlushing = true;
      try {
        if (timer !== null) {
          clearTimeout(timer);
          timer = null;
        }
        // Input can arrive while the trailing request is awaiting its reply.
        // Keep draining until both the active request and latest value settle.
        while (inFlight !== null || pending !== null) {
          if (inFlight !== null) {
            await inFlight;
          } else if (pending !== null) {
            const next = pending.value;
            pending = null;
            await dispatch(next);
          }
        }
      } finally {
        isFlushing = false;
      }
    },
    cancel() {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      pending = null;
    },
  };
}

export class RealtimeParamPreview<T> {
  private disposed = false;
  private readonly throttled: TrailingPreview<T>;
  private cancelPromise: Promise<void> | null = null;
  private nextGesturePending: { value: T } | null = null;

  constructor(send: (value: T) => Promise<unknown>, intervalMs = 25) {
    this.throttled = createTrailingPreview(value => this.disposed ? Promise.resolve() : send(value), intervalMs);
  }

  push(value: T) {
    if (this.disposed) return;
    if (this.cancelPromise !== null) {
      this.nextGesturePending = { value };
      return;
    }
    this.throttled.push(value);
  }

  async commit(commit: () => Promise<unknown>) {
    if (this.disposed) return;
    if (this.cancelPromise !== null) {
      await this.cancelPromise;
    }
    await this.throttled.flush();
    if (!this.disposed) await commit();
    this.throttled.cancel();
  }

  async cancel(revert: T, send: (value: T) => Promise<unknown>) {
    if (this.disposed) return;
    this.nextGesturePending = null;
    this.throttled.cancel();

    while (this.cancelPromise !== null) {
      await this.cancelPromise;
    }

    const runCancel = async () => {
      await this.throttled.flush();
      await Promise.resolve()
        .then(() => this.disposed ? undefined : send(revert))
        .catch(() => undefined);
    };

    const currentPromise = runCancel().finally(() => {
      if (this.cancelPromise === currentPromise) {
        this.cancelPromise = null;
        if (!this.disposed && this.nextGesturePending !== null) {
          const next = this.nextGesturePending.value;
          this.nextGesturePending = null;
          this.throttled.push(next);
        }
      }
    });

    this.cancelPromise = currentPromise;
    await currentPromise;
  }

  /** Retires a removed target without reverting or committing it after deletion. */
  dispose() {
    this.disposed = true;
    this.nextGesturePending = null;
    this.throttled.cancel();
  }
}
