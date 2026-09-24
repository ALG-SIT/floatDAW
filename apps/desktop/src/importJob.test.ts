import { describe, expect, it, vi } from "vitest";
import { IMPORT_CANCELLED_MARKER, runImportJob, type ImportProgressPayload } from "./importJob";

type Handler = (event: { payload: ImportProgressPayload }) => void;

function progress(
  jobId: string,
  stage: string,
  overrides: Partial<ImportProgressPayload> = {},
): ImportProgressPayload {
  return {
    job_id: jobId,
    file_name: "kick.wav",
    stage,
    progress: stage === "done" ? 1 : 0.5,
    error: null,
    ...overrides,
  };
}

/**
 * Test double recording the exact order of `listen` / `invoke` / `unlisten`.
 *
 * `emit` fans out to every currently-registered handler, so a listener that was never removed
 * keeps receiving events and is detectable.
 */
function createBackend() {
  const calls: string[] = [];
  const handlers = new Set<Handler>();
  let onInvoke: (() => void) | null = null;
  let invokeResult: Promise<unknown> = Promise.resolve();

  return {
    calls,
    handlerCount: () => handlers.size,
    emit(payload: ImportProgressPayload) {
      for (const handler of [...handlers]) handler({ payload });
    },
    /** Runs `fn` when `invoke` is called, letting a test emit before/while it resolves. */
    setOnInvoke(fn: () => void) {
      onInvoke = fn;
    },
    setInvokeResult(result: Promise<unknown>) {
      invokeResult = result;
    },
    deps: {
      async listen(_event: string, handler: Handler) {
        calls.push("listen");
        handlers.add(handler);
        return () => {
          calls.push("unlisten");
          handlers.delete(handler);
        };
      },
      async invoke(command: string, args: Record<string, unknown>) {
        calls.push(`invoke:${command}:${String(args.jobId)}`);
        onInvoke?.();
        return invokeResult;
      },
    },
  };
}

describe("runImportJob", () => {
  it("registers the progress listener before invoking the backend", async () => {
    const backend = createBackend();
    backend.setOnInvoke(() => backend.emit(progress("job-1", "done")));

    await runImportJob(backend.deps, {
      path: "/a/kick.wav",
      trackId: "track-1",
      startSample: 0,
      jobId: "job-1",
    });

    expect(backend.calls[0]).toBe("listen");
    expect(backend.calls[1]).toBe("invoke:import_media_to_track:job-1");
  });

  it("completes when the terminal event arrives before invoke resolves", async () => {
    // The cache-hit race: the backend finishes and emits `done` while the invoke promise is
    // still pending. Missing this event is what hung the UI indefinitely.
    const backend = createBackend();
    backend.setOnInvoke(() => backend.emit(progress("job-fast", "done")));
    backend.setInvokeResult(new Promise((resolve) => setTimeout(resolve, 5)));

    await expect(
      runImportJob(backend.deps, {
        path: "/a/kick.wav",
        trackId: null,
        startSample: 0,
        jobId: "job-fast",
      }),
    ).resolves.toBeUndefined();
    expect(backend.handlerCount()).toBe(0);
  });

  it("uses the new-track command and omits trackId when no track is given", async () => {
    const backend = createBackend();
    backend.setOnInvoke(() => backend.emit(progress("job-2", "done")));

    await runImportJob(backend.deps, {
      path: "/a/kick.wav",
      trackId: null,
      startSample: 128,
      jobId: "job-2",
    });

    expect(backend.calls).toContain("invoke:import_media_new_track:job-2");
  });

  it("removes the listener after a successful import", async () => {
    const backend = createBackend();
    backend.setOnInvoke(() => backend.emit(progress("job-3", "done")));

    await runImportJob(backend.deps, {
      path: "/a/kick.wav",
      trackId: "t",
      startSample: 0,
      jobId: "job-3",
    });

    expect(backend.calls).toContain("unlisten");
    expect(backend.handlerCount()).toBe(0);
  });

  it("removes the listener and rejects when the import fails", async () => {
    const backend = createBackend();
    backend.setOnInvoke(() =>
      backend.emit(progress("job-4", "failed", { error: "disk full" })),
    );

    await expect(
      runImportJob(backend.deps, {
        path: "/a/kick.wav",
        trackId: "t",
        startSample: 0,
        jobId: "job-4",
      }),
    ).rejects.toThrow("disk full");
    expect(backend.handlerCount()).toBe(0);
  });

  it("removes the listener and rejects when the import is cancelled", async () => {
    const backend = createBackend();
    backend.setOnInvoke(() => backend.emit(progress("job-5", "cancelled")));

    await expect(
      runImportJob(backend.deps, {
        path: "/a/kick.wav",
        trackId: "t",
        startSample: 0,
        jobId: "job-5",
      }),
    ).rejects.toThrow(IMPORT_CANCELLED_MARKER);
    expect(backend.handlerCount()).toBe(0);
  });

  it("removes the listener when invoke itself rejects", async () => {
    const backend = createBackend();
    backend.setInvokeResult(Promise.reject(new Error("command not found")));

    await expect(
      runImportJob(backend.deps, {
        path: "/a/kick.wav",
        trackId: "t",
        startSample: 0,
        jobId: "job-6",
      }),
    ).rejects.toThrow("command not found");
    expect(backend.handlerCount()).toBe(
      0,
      // A leaked listener here would accumulate one handler per failed import.
    );
  });

  it("ignores events belonging to other jobs", async () => {
    const backend = createBackend();
    const onProgress = vi.fn();
    backend.setOnInvoke(() => {
      backend.emit(progress("someone-else", "done"));
      backend.emit(progress("job-7", "decode", { progress: 0.3 }));
      backend.emit(progress("job-7", "done"));
    });

    await runImportJob(
      { ...backend.deps, onProgress },
      { path: "/a/kick.wav", trackId: "t", startSample: 0, jobId: "job-7" },
    );

    expect(onProgress).toHaveBeenCalledTimes(2);
    expect(onProgress.mock.calls.map(([p]) => p.stage)).toEqual(["decode", "done"]);
  });

  it("leaves no listener behind across a multi-file batch", async () => {
    const backend = createBackend();
    for (const jobId of ["batch-1", "batch-2", "batch-3"]) {
      backend.setOnInvoke(() => backend.emit(progress(jobId, "done")));
      await runImportJob(backend.deps, {
        path: `/a/${jobId}.wav`,
        trackId: null,
        startSample: 0,
        jobId,
      });
      expect(backend.handlerCount()).toBe(0);
    }
    expect(backend.calls.filter((call) => call === "listen")).toHaveLength(3);
    expect(backend.calls.filter((call) => call === "unlisten")).toHaveLength(3);
  });
  it("does not leak an unhandled rejection when a failed event precedes a rejected invoke", async () => {
    // Node's process object (vitest runs this file in the node environment; the app tsconfig
    // has no Node typings, so describe the two methods used here).
    const nodeProcess = (globalThis as unknown as {
      process: {
        on(event: "unhandledRejection", listener: (reason: unknown) => void): void;
        off(event: "unhandledRejection", listener: (reason: unknown) => void): void;
      };
    }).process;
    const unhandled: unknown[] = [];
    const onUnhandled = (reason: unknown) => unhandled.push(reason);
    nodeProcess.on("unhandledRejection", onUnhandled);
    try {
      const backend = createBackend();
      backend.setOnInvoke(() => backend.emit(progress("job-8", "failed", { error: "decode" })));
      backend.setInvokeResult(Promise.reject(new Error("import command failed")));

      await expect(
        runImportJob(backend.deps, { path: "/a/kick.wav", trackId: "t", startSample: 0, jobId: "job-8" }),
      ).rejects.toThrow("import command failed");
      // Give Node a turn to report any rejection that nobody observed.
      await new Promise((resolve) => setTimeout(resolve, 10));
      expect(unhandled).toEqual([]);
    } finally {
      nodeProcess.off("unhandledRejection", onUnhandled);
    }
  });
});
