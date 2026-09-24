/**
 * Client half of the audio-import protocol.
 *
 * Extracted from `App.tsx` so the ordering guarantees below can be tested directly rather than
 * through a full app render:
 *
 * 1. the progress listener is registered *before* the backend is invoked, and
 * 2. the listener is torn down on every exit path.
 *
 * Both were broken in the first implementation: the job id came back from `invoke`, so the
 * listener could only be attached afterwards and a cache-hit import could emit `done` before
 * anyone was subscribed — hanging the UI forever. The `unlisten` function was also stored via
 * `.then()`, so a job that settled before that callback ran leaked its listener.
 */

/** Progress event emitted by one backend import job. */
export type ImportProgressPayload = {
  job_id: string;
  file_name: string;
  stage: string;
  progress: number;
  error: string | null;
};

/** Terminal stages, after which no further events arrive for a job. */
const TERMINAL_STAGES = new Set(["done", "failed", "cancelled"]);

/** Internal marker strings for errors this module cannot localize itself; the caller (which has
 * access to `t`) is expected to translate them before display. */
export const IMPORT_FAILED_MARKER = "__import_failed__";
export const IMPORT_CANCELLED_MARKER = "__import_cancelled__";

/** Injectable environment, so tests can drive the protocol without Tauri. */
export type ImportJobDeps = {
  invoke: (command: string, args: Record<string, unknown>) => Promise<unknown>;
  listen: (
    event: string,
    handler: (event: { payload: ImportProgressPayload }) => void,
  ) => Promise<() => void>;
  /** Reports every progress update for this job, including terminal ones. */
  onProgress?: (payload: ImportProgressPayload) => void;
};

export type ImportJobRequest = {
  path: string;
  trackId: string | null;
  startSample: number;
  /** Caller-minted job id. Must be known before `invoke` so the listener can precede it. */
  jobId: string;
};

/**
 * Runs one import to completion.
 *
 * Resolves when the job reports `done`. Rejects if it reports `failed` or `cancelled`, or if
 * the invoke itself fails. The progress listener is always removed before returning.
 */
export async function runImportJob(
  deps: ImportJobDeps,
  request: ImportJobRequest,
): Promise<void> {
  const { path, trackId, startSample, jobId } = request;

  let settle: ((error?: Error) => void) | null = null;
  let pendingResult: Error | "done" | null = null;
  const completion = new Promise<void>((resolve, reject) => {
    settle = (error) => (error ? reject(error) : resolve());
  });
  // A terminal event can reject `completion` while `invoke` is still pending; if `invoke` then
  // rejects too, `completion` is never awaited. Mark it observed so that path does not surface
  // as an unhandled rejection (the awaited path below still sees the rejection).
  completion.catch(() => undefined);
  // `settle` is assigned synchronously by the Promise executor, but record any terminal event
  // that arrives before it is wired up so nothing can be dropped.
  const finish = (result: Error | "done") => {
    if (settle) {
      settle(result === "done" ? undefined : result);
    } else {
      pendingResult = result;
    }
  };

  const unlisten = await deps.listen("float://import-progress", (event) => {
    const payload = event.payload;
    if (payload.job_id !== jobId) return;
    deps.onProgress?.(payload);
    if (!TERMINAL_STAGES.has(payload.stage)) return;
    if (payload.stage === "done") finish("done");
    else if (payload.stage === "failed") finish(new Error(payload.error || IMPORT_FAILED_MARKER));
    else finish(new Error(IMPORT_CANCELLED_MARKER));
  });

  try {
    if (pendingResult !== null) {
      // A terminal event landed while the listener was being registered.
      if (pendingResult === "done") return;
      throw pendingResult;
    }
    const args = trackId
      ? { path, trackId, startSample, jobId }
      : { path, startSample, jobId };
    await deps.invoke(
      trackId ? "import_media_to_track" : "import_media_new_track",
      args,
    );
    await completion;
  } finally {
    // Unconditional: the listener must not outlive the job on any path, including a rejected
    // invoke, a failed import, or a cancellation.
    unlisten();
  }
}
