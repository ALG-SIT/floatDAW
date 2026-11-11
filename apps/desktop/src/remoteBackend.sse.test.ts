// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { installRemoteBackend } from "./remoteBackend";

const encoder = new TextEncoder();

function reconnectFixture() {
  vi.useFakeTimers();
  const NativeAbortController = globalThis.AbortController;
  const aborts: AbortController[] = [];
  vi.stubGlobal("AbortController", class extends NativeAbortController {
    constructor() { super(); aborts.push(this); }
  });
  const streams: ReadableStreamDefaultController<Uint8Array>[] = [];
  const fetchMock = vi.fn((_url: string, options: RequestInit) => {
    const stream = new ReadableStream<Uint8Array>({ start(controller) {
      streams.push(controller);
      controller.enqueue(encoder.encode(": connected\n\n"));
      options.signal?.addEventListener("abort", () => {
        try { controller.error(new DOMException("Aborted", "AbortError")); } catch { /* already closed */ }
      }, { once: true });
    } });
    return Promise.resolve(new Response(stream));
  });
  vi.stubGlobal("fetch", fetchMock);
  installRemoteBackend("http://backend", "test");
  const api = window.__TAURI_INTERNALS__!;
  const received = vi.fn();
  const handler = api.transformCallback(received);
  const listen = () => api.invoke("plugin:event|listen", { event: "float://event", handler });
  return { aborts, streams, fetchMock, received, listen };
}

it.each(["EOF", "read error"])("reconnects once after unexpected %s and retains listeners", async termination => {
  const fixture = reconnectFixture();
  await fixture.listen();
  if (termination === "EOF") fixture.streams[0].close();
  else fixture.streams[0].error(new Error("lost stream"));
  await flush();
  let ready = false;
  const pendingListener = fixture.listen().then(() => { ready = true; });
  await flush();
  expect(ready).toBe(false);
  expect(fixture.fetchMock).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1000);
  expect(fixture.fetchMock).toHaveBeenCalledTimes(2);
  await pendingListener;
  fixture.streams[1].enqueue(encoder.encode('data: {"event":"float://event","payload":{"revision":9}}\n\n'));
  await flush();
  expect(fixture.received).toHaveBeenCalledWith(expect.objectContaining({ payload: { revision: 9 } }));
  fixture.aborts.forEach(controller => controller.abort());
  await flush();
  await vi.advanceTimersByTimeAsync(2000);
  expect(fixture.fetchMock).toHaveBeenCalledTimes(2);
});

it.each(["reading", "retry delay"])("explicit abort stops SSE while %s", async phase => {
  const fixture = reconnectFixture();
  await fixture.listen();
  if (phase === "retry delay") {
    fixture.streams[0].error(new Error("lost stream"));
    await flush();
  }
  fixture.aborts[0].abort();
  await flush();
  await vi.advanceTimersByTimeAsync(3000);
  expect(fixture.fetchMock).toHaveBeenCalledTimes(1);
});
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
