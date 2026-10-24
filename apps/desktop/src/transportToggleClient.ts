/**
 * Client side of the backend-owned transport toggle, one instance per owner lifetime
 * (the main window's project session, or one detached editor window).
 *
 * Lifecycle:
 * - The backend issues a registration TICKET bound to this window. Request ids are `<ticket>:<n>`; an id
 *   never admits a client by itself, so a client of an old project, or one that was released, is refused.
 * - Presses are sent one at a time in press order (the second waits, already numbered, for the first ACK).
 * - A failed attempt is retried with the SAME id, up to `MAX_ATTEMPTS` times back to back: a failure before
 *   commit leaves nothing behind and an ambiguous failure after commit returns the recorded result. The last
 *   failure is rethrown so the caller can show it. Nothing is re-registered or re-sent automatically.
 *   When the retries are exhausted the ticket is RETIRED on the spot (released, then forgotten) so it cannot
 *   leak; the failed press is never resent and the next new press registers a fresh ticket.
 * - `close()` cancels every press that has not been sent yet (they reject with `TransportToggleCancelled`,
 *   which callers must not show or apply), lets an in-flight press settle, then releases the ticket. Every
 *   caller of `close()` waits for the same settlement. If the backend is unavailable the release is best
 *   effort: the native window/process lifecycle retires whatever remains.
 */
export const MAX_ATTEMPTS = 3;

export class TransportToggleCancelled extends Error {
  constructor() {
    super("transport toggle cancelled");
    this.name = "TransportToggleCancelled";
  }
}

export interface TransportBackend {
  register(): Promise<string>;
  release(ticket: string): Promise<unknown>;
  toggle(requestId: string): Promise<unknown>;
}

export class TransportToggleClient<T = unknown> {
  private ticket: Promise<string> | null = null;
  private sequence = 0;
  private tail: Promise<unknown> = Promise.resolve();
  private closed = false;
  /** The one settlement every `close()` call (concurrent or repeated) waits for. */
  private closing: Promise<void> | null = null;

  constructor(private readonly backend: TransportBackend) {}

  /** One physical press. Resolves with the backend result, or rejects (never applies after `close`). */
  toggle(): Promise<T> {
    if (this.closed) return Promise.reject(new TransportToggleCancelled());
    const run = async (): Promise<T> => {
      if (this.closed) throw new TransportToggleCancelled(); // cancelled before it was ever sent
      const ticket = await this.ensureTicket();
      if (this.closed) throw new TransportToggleCancelled();
      this.sequence += 1;
      const requestId = `${ticket}:${this.sequence}`;
      let lastError: unknown;
      for (let attempt = 0; attempt < MAX_ATTEMPTS; attempt += 1) {
        try {
          return (await this.backend.toggle(requestId)) as T;
        } catch (error) {
          lastError = error;
        }
      }
      // The ticket was refused or the backend keeps failing: retire it for good (release, then forget) so it
      // cannot leak. The failed press is never resent; the next NEW press registers a fresh ticket.
      this.ticket = null;
      await this.release(ticket);
      throw lastError;
    };
    const result = this.tail.then(run, run);
    this.tail = result.catch(() => undefined);
    return result;
  }

  /**
   * Cancels unsent presses, waits for the in-flight one (and its retries), then retires the ticket.
   * Concurrent and repeated calls return the same settlement.
   */
  close(): Promise<void> {
    if (!this.closing) {
      this.closed = true;
      this.closing = this.settle();
    }
    return this.closing;
  }

  private async settle(): Promise<void> {
    await this.tail;
    const pending = this.ticket;
    this.ticket = null;
    if (!pending) return;
    let ticket: string;
    try {
      ticket = await pending;
    } catch {
      return; // registration failed: there is nothing to release
    }
    await this.release(ticket);
  }

  /** Best-effort backend release. When the backend is unavailable the native window/process lifecycle is the last guarantee. */
  private async release(ticket: string): Promise<void> {
    try {
      await this.backend.release(ticket);
    } catch {
      /* already retired (project switch / window destroyed) or backend unavailable */
    }
  }

  private ensureTicket(): Promise<string> {
    if (!this.ticket) {
      this.ticket = this.backend.register().catch(error => {
        this.ticket = null;
        throw error;
      });
    }
    return this.ticket;
  }
}
