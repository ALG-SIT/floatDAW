/**
 * Deterministic test hooks — event-loss injection for the resync tests.
 *
 * These hooks let an E2E/integration test simulate WebContent suspension and
 * dropped projection events WITHOUT touching the backend Command path or state
 * update: only the *frontend delivery* of `float://event` is gated here.
 *
 * The whole module is behind the compile-time constant `__FLOAT_TEST_HOOKS__`
 * (injected by vite.config `define`). Production (`vite build`, default mode)
 * folds it to `false`, so the install branch becomes `if (false) { ... }` and
 * the minifier strips it — no `window.__FLOAT_TEST__` and no drop logic ship.
 * The E2E build uses `vite build --mode test`, which sets it to `true`.
 */

// Injected by vite.config.ts `define`. `vitest` (no define) falls back to the
// env var so unit tests can opt in if needed.
declare const __FLOAT_TEST_HOOKS__: boolean;

function hooksCompiledIn(): boolean {
  try {
    return __FLOAT_TEST_HOOKS__;
  } catch {
    return import.meta.env?.VITE_FLOAT_TEST_HOOKS === "1";
  }
}

export function testHooksEnabled(): boolean {
  return hooksCompiledIn();
}

interface DeliveryGate {
  // when false, ALL revision events are dropped (simulated suspension)
  deliveryEnabled: boolean;
  // explicit revisions to drop even while delivery is enabled
  droppedRevisions: Set<number>;
}

const gate: DeliveryGate = {
  deliveryEnabled: true,
  droppedRevisions: new Set(),
};

/** Predicate the resync coordinator consults for each revision event. */
export function shouldDeliverRevision(revision: number): boolean {
  if (!testHooksEnabled()) return true;
  if (!gate.deliveryEnabled) return false;
  if (gate.droppedRevisions.has(revision)) return false;
  return true;
}

/**
 * True when the frontend is (test-)simulated as frozen: the command-path
 * post-commit refresh must be suppressed too, otherwise a UI-issued command
 * would re-sync the frontend and the "backend advanced while frontend stale"
 * scenario could never be observed (Codex F5). Compile-time false in
 * production, so command refreshes always run there.
 */
export function frontendDeliveryFrozen(): boolean {
  return testHooksEnabled() && !gate.deliveryEnabled;
}

export interface TestHooksApi {
  /** Stop/resume delivering revision events to the frontend. */
  setEventDelivery(enabled: boolean): void;
  /** Drop specific revisions even while delivery is on (stale/duplicate cases). */
  dropRevisions(revisions: number[]): void;
  /** Clear all drop rules and re-enable delivery. */
  reset(): void;
  /** Read the current gate for assertions. */
  state(): { deliveryEnabled: boolean; dropped: number[] };
}

/**
 * Installs `window.__FLOAT_TEST__` when test hooks are enabled. The `resync`
 * callback lets a test explicitly ask the app to recover (simulating a resume
 * trigger) once it has re-enabled delivery. Returns the api (or undefined).
 */
export function installTestHooks(resync: (reason: "manual") => void): TestHooksApi | undefined {
  // `__FLOAT_TEST_HOOKS__` is a compile-time constant; in production it folds to
  // `false` and this whole block (incl. the "__FLOAT_TEST__" string) is stripped.
  if (!__FLOAT_TEST_HOOKS__ || typeof window === "undefined") return undefined;
  const api: TestHooksApi = {
    setEventDelivery(enabled: boolean) {
      gate.deliveryEnabled = enabled;
    },
    dropRevisions(revisions: number[]) {
      for (const r of revisions) gate.droppedRevisions.add(r);
    },
    reset() {
      gate.deliveryEnabled = true;
      gate.droppedRevisions.clear();
    },
    resync: undefined as unknown as (reason: "manual") => void,
  } as TestHooksApi & { resync: unknown };
  (api as unknown as { resync: (reason: "manual") => void }).resync = resync;
  (window as Window & { __FLOAT_TEST__?: TestHooksApi }).__FLOAT_TEST__ = api;
  return api;
}
