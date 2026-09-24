// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { camelToSnake, convertTopLevelArgs, installRemoteBackend } from "./remoteBackend";
import type { FloatAutomationApi } from "./automationTypes";

describe("remoteBackend", () => {
  beforeEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__FLOAT_AUTOMATION__;
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("converts camelCase to snake_case correctly", () => {
    expect(camelToSnake("trackId")).toBe("track_id");
    expect(camelToSnake("gainDb")).toBe("gain_db");
    expect(camelToSnake("positionSample")).toBe("position_sample");
    expect(camelToSnake("already_snake")).toBe("already_snake");
  });

  it("converts only top-level object keys", () => {
    const input = {
      trackId: "track-1",
      sampleRate: 48000,
      nestedObject: {
        keepCamelCase: 123,
      },
      arrayProp: [{ innerKey: true }],
    };
    const output = convertTopLevelArgs(input);
    expect(output).toEqual({
      track_id: "track-1",
      sample_rate: 48000,
      nested_object: {
        keepCamelCase: 123,
      },
      array_prop: [{ innerKey: true }],
    });
  });

  it("installs __TAURI_INTERNALS__ when customUrl is provided", () => {
    const installed = installRemoteBackend("http://127.0.0.1:43123", "test-token");
    expect(installed).toBe(true);
    expect(window.__TAURI_INTERNALS__).toBeDefined();
    expect(typeof window.__TAURI_INTERNALS__?.invoke).toBe("function");
    expect(typeof window.__TAURI_INTERNALS__?.transformCallback).toBe("function");
    expect(typeof window.__TAURI_INTERNALS__?.unregisterCallback).toBe("function");
  });

  it("handles invoke success with top-level key conversion and bearer token", async () => {
    installRemoteBackend("http://127.0.0.1:43123", "secret-token");

    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({ result: { revision: 42 } }),
    });
    vi.stubGlobal("fetch", fetchMock);

    const result = await window.__TAURI_INTERNALS__!.invoke("apply_batch", {
      trackId: "t-1",
      sampleRate: 44100,
    });

    expect(result).toEqual({ revision: 42 });
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, options] = fetchMock.mock.calls[0];
    expect(url).toBe("http://127.0.0.1:43123/invoke/apply_batch");
    expect(options.method).toBe("POST");
    expect(options.headers).toEqual({
      "Content-Type": "application/json",
      Authorization: "Bearer secret-token",
    });
    expect(JSON.parse(options.body)).toEqual({
      track_id: "t-1",
      sample_rate: 44100,
    });
  });

  it("throws when invoke returns an error payload", async () => {
    installRemoteBackend("http://127.0.0.1:43123", "secret-token");

    const fetchMock = vi.fn().mockResolvedValue({
      ok: false,
      status: 400,
      json: async () => ({ error: { message: "Track not found" } }),
    });
    vi.stubGlobal("fetch", fetchMock);

    await expect(
      window.__TAURI_INTERNALS__!.invoke("query_state", { trackId: "missing" }),
    ).rejects.toThrow("Track not found");
  });

  it("intercepts pick_audio_file with __FLOAT_AUTOMATION__.nextFilePath", async () => {
    installRemoteBackend("http://127.0.0.1:43123", "secret-token");

    const automation: FloatAutomationApi = {
      snapshot: vi.fn(),
      actions: vi.fn(),
      nextFilePath: "/path/to/test.wav",
    };
    window.__FLOAT_AUTOMATION__ = automation;

    const result = await window.__TAURI_INTERNALS__!.invoke("pick_audio_file");
    expect(result).toBe("/path/to/test.wav");
    expect(automation.nextFilePath).toBeUndefined();
  });

  it("handles event listen, sse delivery, and unlisten", async () => {
    installRemoteBackend("http://127.0.0.1:43123", "secret-token");

    // Mock readable stream for SSE
    const stream = new ReadableStream({
      start(controller) {
        const text =
          ': connected\n\n' +
          'data: {"event":"float://event","payload":{"type":"revision","revision":5}}\n\n';
        controller.enqueue(new TextEncoder().encode(text));
      },
    });

    const fetchMock = vi.fn().mockImplementation((url: string) => {
      if (url.endsWith("/events")) {
        return Promise.resolve({
          ok: true,
          status: 200,
          body: stream,
        });
      }
      return Promise.reject(new Error("unexpected url"));
    });
    vi.stubGlobal("fetch", fetchMock);

    const receivedEvents: unknown[] = [];
    const callbackId = window.__TAURI_INTERNALS__!.transformCallback((msg) => {
      receivedEvents.push(msg);
    });

    const listenerId = await window.__TAURI_INTERNALS__!.invoke("plugin:event|listen", {
      event: "float://event",
      handler: callbackId,
    });

    expect(typeof listenerId).toBe("number");

    // Wait a tick for stream reading
    await new Promise((r) => setTimeout(r, 50));

    expect(receivedEvents.length).toBe(1);
    expect(receivedEvents[0]).toEqual({
      event: "float://event",
      id: listenerId,
      payload: { type: "revision", revision: 5 },
    });

    // Test unlisten
    await window.__TAURI_INTERNALS__!.invoke("plugin:event|unlisten", {
      event: "float://event",
      eventId: listenerId,
    });
  });
  it("reconnects the SSE stream after the server closes it cleanly", async () => {
    vi.useFakeTimers();
    try {
      installRemoteBackend("http://127.0.0.1:43124", "");
      const sseBody = (revision: number, close: boolean) => new ReadableStream({
        start(controller) {
          controller.enqueue(new TextEncoder().encode(
            `data: {"event":"float://event","payload":{"type":"revision","revision":${revision}}}\n\n`,
          ));
          if (close) controller.close();
        },
      });
      let connections = 0;
      const fetchMock = vi.fn().mockImplementation((url: string) => {
        if (!url.endsWith("/events")) return Promise.reject(new Error("unexpected url"));
        connections += 1;
        return Promise.resolve({ ok: true, status: 200, body: sseBody(connections, connections === 1) });
      });
      vi.stubGlobal("fetch", fetchMock);

      const received: unknown[] = [];
      const callbackId = window.__TAURI_INTERNALS__!.transformCallback((msg) => received.push(msg));
      await window.__TAURI_INTERNALS__!.invoke("plugin:event|listen", { event: "float://event", handler: callbackId });

      await vi.advanceTimersByTimeAsync(10);
      expect(received).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1_000);
      expect(connections).toBe(2);
      expect(received).toHaveLength(2);
    } finally {
      vi.useRealTimers();
    }
  });
});
