// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { installRemoteBackend } from "./remoteBackend";

const encoder = new TextEncoder();
const flush = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
  delete window.__TAURI_INTERNALS__;
});

it("waits for subscription readiness before admitting a short export", async () => {
  let controller!: ReadableStreamDefaultController<Uint8Array>;
  const stream = new ReadableStream<Uint8Array>({ start(c) { controller = c; } });
  let respond!: (response: Response) => void;
  const pendingResponse = new Promise<Response>(resolve => { respond = resolve; });
  const fetchMock = vi.fn((url: string) => {
    if (url.endsWith("/events")) return pendingResponse;
    controller.enqueue(encoder.encode('data: {"event":"float://export-progress","payload":{"job_id":"short","done":true}}\n\n'));
    return Promise.resolve(new Response(JSON.stringify({ result: { job_id: "short" } })));
  });
  vi.stubGlobal("fetch", fetchMock);
  installRemoteBackend("http://backend", "test");
  const api = window.__TAURI_INTERNALS__!;
  const received = vi.fn();
  const handler = api.transformCallback(received);
  let admitted = false;
  const listen = api.invoke("plugin:event|listen", { event: "float://export-progress", handler })
    .then(() => { admitted = true; });
  await flush();
  expect(admitted).toBe(false);
  respond(new Response(stream));
  await flush();
  // The backend emits this marker only after registering its subscriber.
  expect(admitted).toBe(false);
  controller.enqueue(encoder.encode(": connec"));
  await flush();
  expect(admitted).toBe(false);
  controller.enqueue(encoder.encode("ted\n\n"));
  await listen;
  await api.invoke("export_audio", {});
  await flush();
  expect(received).toHaveBeenCalledWith(expect.objectContaining({
    payload: { job_id: "short", done: true },
  }));
});
