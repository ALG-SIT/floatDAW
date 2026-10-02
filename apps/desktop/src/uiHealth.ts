/**
 * UIRUN-01 investigation / permanent UI-health instrumentation.
 *
 * Tracks the projection pipeline stages
 *   CommandIssued → CommandCommitted → ProjectionEmitted → ProjectionReceived
 *   → ProjectionApplied → ReactCommitted → FramePainted
 * from the frontend side, captures console output and uncaught errors, and
 * exposes a read-only snapshot on `window.__FLOAT_UI_HEALTH__` for E2E tests.
 *
 * Capture is in-memory only (bounded ring buffers). Forwarding to the backend
 * log file happens only when the backend reports `ui_health_enabled` (debug
 * builds); release builds never forward.
 */

export interface UiErrorEntry {
  message: string;
  stack?: string;
  timestamp: number;
}

export interface UiHealthSnapshot {
  receivedProjectionRevision: number;
  appliedProjectionRevision: number;
  lastReactCommitRevision: number;
  lastPaintedRevision: number;
  lastCommandAt: number | null;
  lastProjectionAt: number | null;
  lastReactCommitAt: number | null;
  lastPaintAt: number | null;
  frontendHeartbeat: number;
  pendingCommandCount: number;
  unhandledErrors: UiErrorEntry[];
  recentConsole: string[];
  /** Projection sync-status (from the ResyncCoordinator), if provided. */
  sync?: unknown;
}

// Provider for the resync coordinator's status, injected by App.tsx so uiHealth
// stays decoupled from the coordinator instance.
let syncStatusProvider: (() => unknown) | null = null;

/** Registers a getter for the projection sync-status. */
export function setSyncStatusProvider(provider: () => unknown): void {
  syncStatusProvider = provider;
}

const state = {
  receivedProjectionRevision: 0,
  appliedProjectionRevision: 0,
  lastReactCommitRevision: 0,
  lastPaintedRevision: 0,
  lastCommandAt: null as number | null,
  lastProjectionAt: null as number | null,
  lastReactCommitAt: null as number | null,
  lastPaintAt: null as number | null,
  frontendHeartbeat: 0,
  pendingCommandCount: 0,
  unhandledErrors: [] as UiErrorEntry[],
  recentConsole: [] as string[],
};

const MAX_CONSOLE = 500;
const MAX_ERRORS = 100;
let pendingLines: string[] = [];
let forwarding = false;
let installed = false;

function now(): number {
  return Date.now();
}

function pushLine(kind: string, message: string) {
  const line = JSON.stringify({ t: now(), kind, message });
  state.recentConsole.push(line);
  if (state.recentConsole.length > MAX_CONSOLE) state.recentConsole.shift();
  pendingLines.push(line);
  if (pendingLines.length > MAX_CONSOLE) pendingLines.shift();
}

function formatArgs(args: unknown[]): string {
  return args
    .map((a) => {
      if (typeof a === "string") return a;
      if (a instanceof Error) return `${a.message}\n${a.stack ?? ""}`;
      try {
        return JSON.stringify(a);
      } catch {
        return String(a);
      }
    })
    .join(" ");
}

/** Installs console/error capture and the heartbeat. Idempotent. */
export function installUiHealth(): void {
  if (installed || typeof window === "undefined") return;
  installed = true;

  for (const level of ["debug", "info", "warn", "error", "log"] as const) {
    const original = console[level].bind(console);
    console[level] = (...args: unknown[]) => {
      pushLine(`console.${level}`, formatArgs(args));
      original(...args);
    };
  }

  window.addEventListener("error", (event) => {
    const entry: UiErrorEntry = {
      message: String(event.message ?? event.error ?? "unknown error"),
      stack: event.error instanceof Error ? event.error.stack : undefined,
      timestamp: now(),
    };
    state.unhandledErrors.push(entry);
    if (state.unhandledErrors.length > MAX_ERRORS) state.unhandledErrors.shift();
    pushLine("window.onerror", `${entry.message}\n${entry.stack ?? ""}`);
  });

  window.addEventListener("unhandledrejection", (event) => {
    const reason = event.reason;
    const entry: UiErrorEntry = {
      message: reason instanceof Error ? reason.message : String(reason),
      stack: reason instanceof Error ? reason.stack : undefined,
      timestamp: now(),
    };
    state.unhandledErrors.push(entry);
    if (state.unhandledErrors.length > MAX_ERRORS) state.unhandledErrors.shift();
    pushLine("unhandledrejection", `${entry.message}\n${entry.stack ?? ""}`);
  });

  const beat = () => {
    state.frontendHeartbeat += 1;
    requestAnimationFrame(beat);
  };
  requestAnimationFrame(beat);

  (window as Window & { __FLOAT_UI_HEALTH__?: unknown }).__FLOAT_UI_HEALTH__ = {
    snapshot: (): UiHealthSnapshot => ({
      ...state,
      unhandledErrors: [...state.unhandledErrors],
      recentConsole: [...state.recentConsole],
      sync: syncStatusProvider ? syncStatusProvider() : undefined,
    }),
  };

  // Resync lifecycle sink: the coordinator calls this with distinct event kinds
  // (revision-gap, resync-start/ok/error, stale-drop, duplicate-drop,
  // event-dropped, applied, resubscribe) so the frontend log separates them.
  (window as Window & { __FLOAT_RESYNC_LOG__?: unknown }).__FLOAT_RESYNC_LOG__ = (
    event: string,
    detail: Record<string, unknown>,
  ) => {
    pushLine(`resync.${event}`, JSON.stringify(detail));
  };
}

/** Starts forwarding captured lines to the backend log (debug builds only). */
export async function startUiHealthForwarding(
  invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>,
): Promise<void> {
  if (forwarding) return;
  try {
    const enabled = await invoke("ui_health_enabled");
    if (enabled !== true) return;
  } catch {
    return; // command unavailable (tests, older backend)
  }
  forwarding = true;
  // Periodic liveness/visibility line: lets the log distinguish "page alive but
  // eval path stalled" from "page fully suspended" (UIRUN-01 diagnosis).
  window.setInterval(() => {
    pushLine(
      "status",
      `visibility=${document.visibilityState} hidden=${document.hidden} hasFocus=${document.hasFocus()} beat=${state.frontendHeartbeat}`,
    );
    // Full health+sync snapshot as one line, so the last-known state is
    // recoverable from .floatdaw/frontend.log even when WebContent later
    // suspends and the WebDriver eval path stops responding.
    const snap = (window as Window & {
      __FLOAT_UI_HEALTH__?: { snapshot: () => UiHealthSnapshot };
    }).__FLOAT_UI_HEALTH__;
    if (snap) {
      const s = snap.snapshot();
      const report = {
        reportedAt: now(),
        heartbeat: s.frontendHeartbeat,
        pending: s.pendingCommandCount,
        errors: s.unhandledErrors.length,
        lastError: s.unhandledErrors[s.unhandledErrors.length - 1] ?? null,
        sync: s.sync,
      };
      pushLine("uihealth", JSON.stringify(report));
      // Persist last-known UI health to .floatdaw/ui-health.json so it is
      // retrievable backend-side (bridge/tests) even if WebContent later stalls.
      void invoke("report_ui_health", { health: JSON.stringify(report) }).catch(() => {});
    }
  }, 2000);
  document.addEventListener("visibilitychange", () => {
    pushLine("event", `visibilitychange -> ${document.visibilityState}`);
  });
  const flush = async () => {
    if (pendingLines.length > 0) {
      const batch = pendingLines;
      pendingLines = [];
      try {
        await invoke("frontend_log", { lines: batch });
      } catch {
        /* keep the app alive even if logging fails */
      }
    }
    window.setTimeout(() => void flush(), 500);
  };
  void flush();
}

/** Marks a user command as issued (CommandIssued). */
export function markCommandIssued(): void {
  state.lastCommandAt = now();
  state.pendingCommandCount += 1;
  pushLine("pipeline", "CommandIssued");
}

/** Marks a user command as settled (resolved or rejected). */
export function markCommandSettled(): void {
  state.pendingCommandCount = Math.max(0, state.pendingCommandCount - 1);
  pushLine("pipeline", "CommandSettled");
}

/** Marks a revision event received from the backend (ProjectionReceived). */
export function markProjectionReceived(revision: number): void {
  state.receivedProjectionRevision = Math.max(state.receivedProjectionRevision, revision);
  state.lastProjectionAt = now();
  pushLine("pipeline", `ProjectionReceived rev=${revision}`);
}

/** Marks a query_state result applied to the store (ProjectionApplied). */
export function markProjectionApplied(revision: number): void {
  state.appliedProjectionRevision = Math.max(state.appliedProjectionRevision, revision);
  pushLine("pipeline", `ProjectionApplied rev=${revision}`);
}

/** Marks a React commit that rendered the given revision (ReactCommitted), then
 * schedules a double-rAF probe to record the paint (FramePainted). */
export function markReactCommit(revision: number): void {
  state.lastReactCommitRevision = Math.max(state.lastReactCommitRevision, revision);
  state.lastReactCommitAt = now();
  pushLine("pipeline", `ReactCommitted rev=${revision}`);
  requestAnimationFrame(() => {
    requestAnimationFrame(() => {
      state.lastPaintedRevision = Math.max(state.lastPaintedRevision, revision);
      state.lastPaintAt = now();
      pushLine("pipeline", `FramePainted rev=${revision}`);
    });
  });
}
