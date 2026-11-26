// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { installRemoteBackend } from "./remoteBackend";

describe.each(["undo", "redo"])("remote %s approval", (method) => {
  const fetchMock = vi.fn();
  const response = (value: unknown) => ({ ok: true, json: async () => value });
  beforeEach(() => {
    installRemoteBackend("http://127.0.0.1:43123");
    fetchMock.mockReset()
      .mockResolvedValueOnce(response({ result: { revision: 42 } }))
      .mockResolvedValueOnce(response({ error: { code: "confirmation_required", message: "History change needs confirmation", unavailable_plugins: ["Lowpass"] } }))
      .mockResolvedValueOnce(response({ result: { revision: 43 } }));
    vi.stubGlobal("fetch", fetchMock);
  });
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    delete window.__TAURI_INTERNALS__;
  });

  it("asks only after a confirmation-required rejection, and cancels without an approved write", async () => {
    const confirm = vi.spyOn(window, "confirm").mockImplementation((message) => {
      expect(fetchMock).toHaveBeenCalledTimes(2);
      expect(message).toContain(method);
      expect(message).toContain("Target revision: 42");
      return false;
    });
    expect(await window.__TAURI_INTERNALS__!.invoke(method)).toBeNull();
    expect(confirm).toHaveBeenCalledOnce();
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual([
      "http://127.0.0.1:43123/invoke/query_state", `http://127.0.0.1:43123/invoke/${method}`,
    ]);
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({ base_revision: 42, approve: false });
  });

  it("uses the UI's localized confirmation without sending its copy to automation", async () => {
    const confirmationCopy = {
      title: method === "undo" ? "元に戻しますか？" : "やり直しますか？",
      unavailable: "{plugins}の状態を取得できませんでした。",
      generic: "この操作は完全には取り消せません。",
      revision: "対象リビジョン: {revision}",
    };
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    expect(await window.__TAURI_INTERNALS__!.invoke(method, { confirmationCopy })).toEqual({ revision: 43 });
    expect(confirm).toHaveBeenCalledExactlyOnceWith(`${confirmationCopy.title}\nLowpassの状態を取得できませんでした。\n対象リビジョン: 42`);
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({ base_revision: 42, approve: false });
    expect(JSON.parse(fetchMock.mock.calls[2][1].body)).toEqual({ base_revision: 42, approve: true });
  });

  it("binds explicit acceptance to the original target revision and payload", async () => {
    const args = { actionId: "history-action", approve: true };
    vi.spyOn(window, "confirm").mockImplementation(() => {
      args.actionId = "replacement";
      return true;
    });
    expect(await window.__TAURI_INTERNALS__!.invoke(method, args)).toEqual({ revision: 43 });
    expect(fetchMock).toHaveBeenCalledTimes(3);
    expect(JSON.parse(fetchMock.mock.calls[2][1].body)).toEqual({
      action_id: "history-action", base_revision: 42, approve: true,
    });
    expect(JSON.parse(fetchMock.mock.calls[1][1].body).approve).toBe(false);
  });

  it("does not prompt for a safe history move", async () => {
    fetchMock.mockReset()
      .mockResolvedValueOnce(response({ result: { revision: 42 } }))
      .mockResolvedValueOnce(response({ result: { revision: 43 } }));
    const confirm = vi.spyOn(window, "confirm");
    expect(await window.__TAURI_INTERNALS__!.invoke(method)).toEqual({ revision: 43 });
    expect(confirm).not.toHaveBeenCalled();
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("propagates unrelated errors without requesting approval", async () => {
    fetchMock.mockReset()
      .mockResolvedValueOnce(response({ result: { revision: 42 } }))
      .mockResolvedValueOnce(response({ error: { message: "finish the active native plug-in edit before undo or redo" } }));
    const confirm = vi.spyOn(window, "confirm");
    await expect(window.__TAURI_INTERNALS__!.invoke(method)).rejects.toThrow("active native");
    expect(confirm).not.toHaveBeenCalled();
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("fails closed when browser confirmation is unavailable", async () => {
    vi.stubGlobal("confirm", undefined);
    expect(await window.__TAURI_INTERNALS__!.invoke(method)).toBeNull();
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("does not refresh or retry a stale approved history target", async () => {
    fetchMock.mockReset()
      .mockResolvedValueOnce(response({ result: { revision: 42 } }))
      .mockResolvedValueOnce(response({ error: { code: "confirmation_required", message: "History change needs confirmation", unavailable_plugins: ["Lowpass"] } }))
      .mockResolvedValueOnce(response({ error: { message: "stale history move" } }));
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    await expect(window.__TAURI_INTERNALS__!.invoke(method)).rejects.toThrow("stale history");
    expect(confirm).toHaveBeenCalledOnce();
    expect(fetchMock).toHaveBeenCalledTimes(3);
    expect(JSON.parse(fetchMock.mock.calls[2][1].body).base_revision).toBe(42);
  });
});
