// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { installRemoteBackend } from "./remoteBackend";

describe("remote duplicate argument contract", () => {
  const fetchMock = vi.fn();
  beforeEach(() => {
    installRemoteBackend("http://127.0.0.1:43123");
    fetchMock.mockReset().mockResolvedValue({ ok: true, json: async () => ({ result: { revision: 43 } }) });
    vi.stubGlobal("fetch", fetchMock);
  });
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    delete window.__TAURI_INTERNALS__;
  });
  it("converts the exact App duplicate invocation to canonical RPC arguments", async () => {
    expect(await window.__TAURI_INTERNALS__!.invoke("duplicate_tracks", { trackIds: ["a", "b"], baseRevision: 42 })).toEqual({ revision: 43 });
    expect(fetchMock).toHaveBeenCalledOnce();
    expect(fetchMock.mock.calls[0][0]).toBe("http://127.0.0.1:43123/invoke/duplicate_tracks");
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ track_ids: ["a", "b"], base_revision: 42 });
  });
  it.each([
    { trackIds: ["a"], baseRevision: 42, includeClips: true, include_clips: false },
    { trackIds: ["a"], track_ids: ["b"], baseRevision: 42 },
    { track_ids: ["b"], trackIds: ["a"], baseRevision: 42 },
    { trackIds: ["a"], baseRevision: 42, base_revision: 43 },
    { trackIds: ["a"], base_revision: 43, baseRevision: 42 },
  ])("does not erase conflicting aliases before dispatch: %j", async (args) => {
    await expect(window.__TAURI_INTERNALS__!.invoke("duplicate_tracks", args)).rejects.toThrow("conflicting");
    expect(fetchMock).not.toHaveBeenCalled();
  });
  it("forwards the opt-in clip mode without changing the revision", async () => {
    await window.__TAURI_INTERNALS__!.invoke("duplicate_tracks", { trackIds: ["a"], baseRevision: 42, includeClips: true });
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ track_ids: ["a"], base_revision: 42, include_clips: true });
  });
  it("accepts identical aliases", async () => {
    await window.__TAURI_INTERNALS__!.invoke("duplicate_tracks", { trackIds: ["a"], track_ids: ["a"], baseRevision: 42, base_revision: 42 });
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ track_ids: ["a"], base_revision: 42 });
  });
  it.each([undefined, null, "42", -1, 1.5, Number.MAX_SAFE_INTEGER + 1])(
    "rejects an invalid or imprecise browser revision %s", async (baseRevision) => {
      await expect(window.__TAURI_INTERNALS__!.invoke("duplicate_tracks", { trackIds: ["a"], baseRevision })).rejects.toThrow("revision");
      expect(fetchMock).not.toHaveBeenCalled();
    },
  );

});
