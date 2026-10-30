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

  it("uses the same-origin exhibition proxy without exposing a bearer token", async () => {
    window.history.replaceState(null, "", "/?exhibitionDaw=1");
    try {
      const fetchMock = vi.fn().mockResolvedValue({ ok: true, json: async () => ({ result: { revision: 0 } }) });
      vi.stubGlobal("fetch", fetchMock);
      expect(installRemoteBackend()).toBe(true);
      await window.__TAURI_INTERNALS__!.invoke("query_state");
      expect(fetchMock.mock.calls[0][0]).toBe(`${window.location.origin}/exhibition/backend/invoke/query_state`);
      expect(fetchMock.mock.calls[0][1].headers.Authorization).toBeUndefined();
    } finally {
      window.history.replaceState(null, "", "/");
    }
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

  it("returns the automation path as a one-file list for pick_import_files", async () => {
    installRemoteBackend("http://127.0.0.1:43123", "secret-token");
    const automation: FloatAutomationApi = { snapshot: vi.fn(), actions: vi.fn(), nextFilePath: "/path/to/song.mid" };
    window.__FLOAT_AUTOMATION__ = automation;

    expect(await window.__TAURI_INTERNALS__!.invoke("pick_import_files")).toEqual(["/path/to/song.mid"]);
    // With no path queued the picker behaves as dismissed instead of calling the HTTP backend.
    expect(await window.__TAURI_INTERNALS__!.invoke("pick_import_files")).toEqual([]);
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

  describe("browser transport source identity", () => {
    const URL_BASE = "http://127.0.0.1:43123";
    const SOURCE_PATTERN = /^browser:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

    function stubFetch(result: unknown = "ok") {
      const fetchMock = vi.fn().mockResolvedValue({ ok: true, status: 200, json: async () => ({ result }) });
      vi.stubGlobal("fetch", fetchMock);
      return fetchMock;
    }

    function bodyAt(fetchMock: ReturnType<typeof vi.fn>, index: number): Record<string, unknown> {
      return JSON.parse(fetchMock.mock.calls[index][1].body as string) as Record<string, unknown>;
    }

    it("adds a short stable browser source to the caller's real no-source transport_register", async () => {
      installRemoteBackend(URL_BASE, "secret-token");
      const fetchMock = stubFetch("ticket-1");

      // The same call App.tsx / PluginEditorPage.tsx make: no arguments at all.
      const ticket = await window.__TAURI_INTERNALS__!.invoke("transport_register");

      expect(ticket).toBe("ticket-1");
      expect(fetchMock.mock.calls[0][0]).toBe(`${URL_BASE}/invoke/transport_register`);
      const body = bodyAt(fetchMock, 0);
      expect(Object.keys(body)).toEqual(["source"]);
      expect(body.source).toMatch(SOURCE_PATTERN);
      expect((body.source as string).length).toBe(44);
      expect(fetchMock.mock.calls[0][1].headers).toEqual({
        "Content-Type": "application/json",
        Authorization: "Bearer secret-token",
      });
    });

    it("uses one source for register, toggle, same-id retry and release, and keeps snake_case request_id", async () => {
      installRemoteBackend(URL_BASE, "secret-token");
      const fetchMock = stubFetch();
      const invoke = window.__TAURI_INTERNALS__!.invoke;

      await invoke("transport_register");
      await invoke("transport_toggle", { requestId: "ticket-1:1" });
      await invoke("transport_toggle", { requestId: "ticket-1:1" });
      await invoke("transport_release", { ticket: "ticket-1" });

      const bodies = [0, 1, 2, 3].map(i => bodyAt(fetchMock, i));
      const source = bodies[0].source;
      expect(source).toMatch(SOURCE_PATTERN);
      expect(bodies.map(b => b.source)).toEqual([source, source, source, source]);
      expect(bodies[1]).toEqual({ request_id: "ticket-1:1", source });
      expect(bodies[2]).toEqual({ request_id: "ticket-1:1", source });
      expect(bodies[3]).toEqual({ ticket: "ticket-1", source });
    });

    it("gives each install its own source", async () => {
      const fetchMock = stubFetch();
      installRemoteBackend(URL_BASE, "secret-token");
      await window.__TAURI_INTERNALS__!.invoke("transport_register");
      installRemoteBackend(URL_BASE, "secret-token");
      await window.__TAURI_INTERNALS__!.invoke("transport_register");

      expect(bodyAt(fetchMock, 0).source).toMatch(SOURCE_PATTERN);
      expect(bodyAt(fetchMock, 1).source).toMatch(SOURCE_PATTERN);
      expect(bodyAt(fetchMock, 0).source).not.toBe(bodyAt(fetchMock, 1).source);
    });

    it("never lets caller arguments override the adapter source", async () => {
      installRemoteBackend(URL_BASE, "secret-token");
      const fetchMock = stubFetch();
      const invoke = window.__TAURI_INTERNALS__!.invoke;

      await invoke("transport_register", { source: "main" });
      await invoke("transport_toggle", { requestId: "t:1", source: "native:0123456789abcdef" });
      await invoke("transport_release", { ticket: "t", source: "plugin-editor-x" });

      for (const i of [0, 1, 2]) {
        expect(bodyAt(fetchMock, i).source).toMatch(SOURCE_PATTERN);
      }
      expect(bodyAt(fetchMock, 0).source).toBe(bodyAt(fetchMock, 2).source);
    });

    it("does not touch other command bodies", async () => {
      installRemoteBackend(URL_BASE, "secret-token");
      const fetchMock = stubFetch();
      const invoke = window.__TAURI_INTERNALS__!.invoke;

      await invoke("apply_batch", { trackId: "t-1" });
      await invoke("transport_play", { source: "caller" });
      await invoke("query_state");

      expect(bodyAt(fetchMock, 0)).toEqual({ track_id: "t-1" });
      expect(bodyAt(fetchMock, 1)).toEqual({ source: "caller" });
      expect(bodyAt(fetchMock, 2)).toEqual({});
    });

    it("sends only transport_release with keepalive, with the same auth", async () => {
      installRemoteBackend(URL_BASE, "secret-token");
      const fetchMock = stubFetch();
      const invoke = window.__TAURI_INTERNALS__!.invoke;

      await invoke("transport_register");
      await invoke("transport_toggle", { requestId: "t:1" });
      await invoke("transport_release", { ticket: "t" });
      await invoke("query_state");

      expect(fetchMock.mock.calls.map(call => call[1].keepalive)).toEqual([undefined, undefined, true, undefined]);
      expect(fetchMock.mock.calls[2][1].headers).toEqual({
        "Content-Type": "application/json",
        Authorization: "Bearer secret-token",
      });
    });
  });
});
