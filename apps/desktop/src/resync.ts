/**
 * Frontend re-synchronisation against the authoritative backend revision.
 *
 * Design (backend is the source of truth):
 *
 *   backend current revision      = authoritative
 *   frontend lastAppliedRevision  = local cursor
 *
 * The frontend must never assume it received every projection event. WebContent
 * suspension, dropped `float://event` messages, subscription re-init, focus/
 * visibility transitions and reloads can all leave the cursor behind. Whenever
 * that is detected we run a *single-shot* recovery: fetch the current snapshot
 * (query_state, which already carries the latest revision and full state) and
 * apply it, monotonically. This is recovery, not steady-state polling.
 *
 * Guarantees:
 *   - the same revision is never applied twice (monotonic cursor),
 *   - an older revision never overwrites a newer one (monotonic guard),
 *   - a resync requested while one is in flight coalesces into one follow-up,
 *   - resync failures are observable,
 *   - it performs no backend audio work — it only reads state.
 *
 * This module is pure and framework-free so it is unit-testable without React.
 * The test-only event-loss gate lives in `testHooks.ts` and is consulted here
 * through an injected predicate, so production builds carry no drop logic.
 */

export type ResyncReason =
  | "initial"
  | "event"
  | "gap"
  | "focus"
  | "visibility"
  | "heartbeat-resume"
  | "resubscribe"
  | "manual";

export type ResyncState = "idle" | "running" | "failed";

export interface Snapshot {
  revision: number;
}

export interface SyncStatus {
  frontendSessionId: string;
  subscriptionGeneration: number;
  backendRevision: number; // newest revision observed from any source
  lastEmittedRevision: number; // last revision the backend told us it emitted
  lastReceivedRevision: number; // last revision an event delivered
  lastAppliedRevision: number; // local cursor
  resyncState: ResyncState;
  lastResyncReason: ResyncReason | null;
  lastResyncResult: "ok" | "error" | null;
  lastResyncError: string | null;
  resyncCount: number;
  duplicateDropCount: number;
  staleDropCount: number;
  gapDetectedCount: number;
  lastAppliedAt: number | null;
  lastResyncAt: number | null;
  // Efficiency accounting (how many resyncs were requested vs actually executed).
  requestedCount: number; // resync requests received
  executedCount: number; // requests that actually fetched a snapshot
  coalescedCount: number; // requests folded into an in-flight resync
  debouncedCount: number; // resume-trigger requests deferred by the min-interval
  skippedByCursorCount: number; // revision events already covered by the cursor
}

export interface ResyncLogger {
  (event: string, detail: Record<string, unknown>): void;
}

function randomId(): string {
  try {
    return crypto.randomUUID();
  } catch {
    return `sess-${Date.now()}-${Math.floor(Math.random() * 1e9)}`;
  }
}

export interface ApplySnapshotOptions {
  /**
   * Allows applying a snapshot carrying the same revision as the current cursor.
   * Useful for runtime-only metadata transitions (e.g. `save_project` clearing
   * `has_unsaved_changes` without bumping revision).
   * Stale revisions (`revision < lastAppliedRevision`) are ALWAYS rejected.
   */
  allowSameRevision?: boolean;
}

/**
 * Owns the local cursor and coordinates single-flight recovery. One instance
 * per app; created in `App.tsx` and exposed for tests.
 */
export class ResyncCoordinator<S extends Snapshot> {
  private status: SyncStatus = {
    frontendSessionId: randomId(),
    subscriptionGeneration: 0,
    backendRevision: 0,
    lastEmittedRevision: 0,
    lastReceivedRevision: 0,
    lastAppliedRevision: -1, // nothing applied yet; first snapshot (rev >= 0) applies
    resyncState: "idle",
    lastResyncReason: null,
    lastResyncResult: null,
    lastResyncError: null,
    resyncCount: 0,
    duplicateDropCount: 0,
    staleDropCount: 0,
    gapDetectedCount: 0,
    lastAppliedAt: null,
    lastResyncAt: null,
    requestedCount: 0,
    executedCount: 0,
    coalescedCount: 0,
    debouncedCount: 0,
    skippedByCursorCount: 0,
  };

  private running = false;
  private pendingReason: ResyncReason | null = null;
  private pendingDebouncedReason: ResyncReason | null = null;
  private deferredDebounce: Promise<void> | null = null;

  constructor(
    private readonly fetchSnapshot: () => Promise<S>,
    private readonly apply: (snapshot: S) => void,
    private readonly log: ResyncLogger = () => {},
    private readonly now: () => number = () => Date.now(),
    private readonly sleep: (delayMs: number) => Promise<void> = (delayMs) =>
      new Promise((resolve) => setTimeout(resolve, delayMs)),
    // Runtime state can change without a project revision (transport/save capture).
    // Refresh it on recovery without replacing project drafts or accepting stale revisions.
    private readonly applyRuntime: (snapshot: S) => void = () => {},
  ) {}

  getStatus(): SyncStatus {
    return { ...this.status };
  }

  /** Bumps the subscription generation (call when (re)creating the listener). */
  newSubscriptionGeneration(): number {
    this.status.subscriptionGeneration += 1;
    this.log("resubscribe", { generation: this.status.subscriptionGeneration });
    return this.status.subscriptionGeneration;
  }

  /**
   * Applies a freshly fetched snapshot under the monotonic guard.
   * Returns true if applied, false if dropped as stale/duplicate.
   */
  applySnapshot(snapshot: S, opts?: ApplySnapshotOptions): boolean {
    const rev = snapshot.revision;
    this.status.backendRevision = Math.max(this.status.backendRevision, rev);
    if (rev < this.status.lastAppliedRevision) {
      this.status.staleDropCount += 1;
      this.log("stale-drop", { revision: rev, cursor: this.status.lastAppliedRevision });
      return false;
    }
    if (rev === this.status.lastAppliedRevision && !opts?.allowSameRevision) {
      this.applyRuntime(snapshot);
      this.status.duplicateDropCount += 1;
      this.log("duplicate-drop", { revision: rev });
      return false;
    }
    this.apply(snapshot);
    this.status.lastAppliedRevision = rev;
    this.status.lastAppliedAt = this.now();
    this.log("applied", { revision: rev });
    return true;
  }

  /**
   * Records a revision event from the backend. If a gap is detected (or the
   * event is simply newer), triggers a single-shot snapshot resync. When the
   * (test-only) delivery gate is closed for this revision, the event is
   * dropped here, simulating a missed projection.
   */
  async onRevisionEvent(
    revision: number,
    opts: { emitted?: number; deliver?: (revision: number) => boolean } = {},
  ): Promise<void> {
    if (opts.emitted !== undefined) {
      this.status.lastEmittedRevision = Math.max(this.status.lastEmittedRevision, opts.emitted);
    }
    if (opts.deliver && !opts.deliver(revision)) {
      this.log("event-dropped", { revision });
      return; // simulated missed event (test only)
    }
    this.status.lastReceivedRevision = Math.max(this.status.lastReceivedRevision, revision);
    this.status.backendRevision = Math.max(this.status.backendRevision, revision);

    // Already covered by the cursor — this is the event for a revision we
    // already applied (e.g. via the command's own post-commit refresh). Do NOT
    // fetch another snapshot: that was the redundant second snapshot per command.
    if (revision <= this.status.lastAppliedRevision) {
      this.status.skippedByCursorCount += 1;
      this.log("already-applied", { revision, cursor: this.status.lastAppliedRevision });
      return;
    }

    const expected = this.status.lastAppliedRevision + 1;
    if (this.status.lastAppliedRevision >= 0 && revision > expected) {
      this.status.gapDetectedCount += 1;
      this.log("revision-gap", { revision, expected });
      await this.requestResync("gap");
    } else {
      // A single new external revision we have not applied — snapshot to fetch
      // the state (projection events carry only the revision, not the payload).
      await this.requestResync("event");
    }
  }

  /**
   * Resume-trigger entry point (focus / visibility / heartbeat-resume). Collapses
   * bursts: if a resync completed within `minIntervalMs`, schedule one trailing
   * resync at the end of the interval. It must not simply drop the trigger:
   * backend state can advance after the recent snapshot but before focus arrives.
   */
  async requestResyncDebounced(reason: ResyncReason, minIntervalMs = 250): Promise<void> {
    const since = this.status.lastResyncAt === null ? Infinity : this.now() - this.status.lastResyncAt;
    if (!this.running && since < minIntervalMs) {
      this.status.debouncedCount += 1;
      this.pendingDebouncedReason = reason;
      const delayMs = Math.max(0, minIntervalMs - since);
      this.log("resync-debounced", { reason, sinceMs: since, deferredMs: delayMs });
      if (this.deferredDebounce === null) {
        this.deferredDebounce = this.runDeferredDebounce(delayMs);
      }
      return this.deferredDebounce;
    }
    await this.requestResync(reason);
  }

  /** Runs the trailing edge of a resume-trigger burst exactly once. */
  private async runDeferredDebounce(delayMs: number): Promise<void> {
    try {
      await this.sleep(delayMs);
      // Drain any trigger that arrives while the trailing snapshot is settling.
      // JavaScript cannot interleave between the loop condition and `finally`,
      // so no reason can be stranded when `deferredDebounce` is cleared.
      while (this.pendingDebouncedReason !== null) {
        const reason = this.pendingDebouncedReason;
        this.pendingDebouncedReason = null;
        await this.requestResync(reason);
      }
    } finally {
      this.deferredDebounce = null;
    }
  }

  /**
   * Single-shot recovery. Coalesces concurrent requests: if one is already
   * running, the latest reason is remembered and one more pass runs afterwards.
   * A coalesced caller awaits the in-flight promise, which resolves only after
   * the whole drain (including the follow-up pass) completes (Codex F6), so
   * `await requestResync()` always means "reconciliation finished".
   */
  async requestResync(reason: ResyncReason): Promise<void> {
    this.status.requestedCount += 1;
    this.pendingReason = reason; // latest reason wins for the next pass
    if (this.running) {
      this.status.coalescedCount += 1;
      return this.inflight ?? Promise.resolve();
    }
    this.running = true;
    this.inflight = this.drain();
    try {
      await this.inflight;
    } finally {
      this.inflight = null;
    }
  }

  private inflight: Promise<void> | null = null;

  /** Runs pending resync passes until no further request is queued. */
  private async drain(): Promise<void> {
    try {
      while (this.pendingReason !== null) {
        const reason = this.pendingReason;
        this.pendingReason = null;
        this.status.resyncState = "running";
        this.status.lastResyncReason = reason;
        this.log("resync-start", { reason });
        try {
          this.status.executedCount += 1;
          const snapshot = await this.fetchSnapshot();
          this.applySnapshot(snapshot);
          this.status.resyncState = "idle";
          this.status.lastResyncResult = "ok";
          this.status.lastResyncError = null;
          this.status.resyncCount += 1;
          this.status.lastResyncAt = this.now();
          this.log("resync-ok", { reason, revision: snapshot.revision });
        } catch (error) {
          this.status.resyncState = "failed";
          this.status.lastResyncResult = "error";
          this.status.lastResyncError = error instanceof Error ? error.message : String(error);
          this.log("resync-error", { reason, error: this.status.lastResyncError });
          // Stop the drain on failure; a later trigger retries. Do not spin.
          this.pendingReason = null;
        }
      }
    } finally {
      this.running = false;
    }
  }
}
