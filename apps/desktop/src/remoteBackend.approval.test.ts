// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { installRemoteBackend } from "./remoteBackend";

const original = () => ({
  batch: { label: "Delete selected tracks", commands: [
    { kind: "delete_track", payload: { track: "track-a" } },
    { kind: "delete_track", payload: { track: "track-b" } },
  ] },
  source: "ui", actionId: "command.delete_tracks", baseRevision: 42,
});

describe("remote destructive approval", () => {
  const fetchMock = vi.fn();
  beforeEach(() => {
    installRemoteBackend("http://127.0.0.1:43123", "test-token");
    fetchMock.mockReset().mockResolvedValue({ ok: true, json: async () => ({ result: { revision: 43 } }) });
    vi.stubGlobal("fetch", fetchMock);
  });
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    delete window.__TAURI_INTERNALS__;
  });

  it("approves state loss only when the adopted card displayed the warning", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    await window.__TAURI_INTERNALS__!.invoke("adopt_draft", { draftId: "draft-a", acknowledgedWarning: true });
    expect(confirm).not.toHaveBeenCalled();
    expect(fetchMock).toHaveBeenCalledOnce();
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ draft_id: "draft-a", approve: true });
  });

  it("does not approve state loss from an unwarned or stale card", async () => {
    await window.__TAURI_INTERNALS__!.invoke("adopt_draft", { draftId: "draft-a", acknowledgedWarning: false });
    await window.__TAURI_INTERNALS__!.invoke("adopt_draft", { draftId: "draft-b" });
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ draft_id: "draft-a", approve: false });
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({ draft_id: "draft-b", approve: false });
  });

  it("cancels without any network request", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    const result = await window.__TAURI_INTERNALS__!.invoke("confirm_destructive", original());
    expect(fetchMock).not.toHaveBeenCalled();
    expect(result).toBeNull();
    expect(confirm).toHaveBeenCalledOnce();
  });

  it("sends the original snapshot only after displaying its exact scope and revision", async () => {
    const args = original();
    const expected = JSON.parse(JSON.stringify(args));
    const confirm = vi.spyOn(window, "confirm").mockImplementation((message) => {
      expect(fetchMock).not.toHaveBeenCalled();
      expect(message).toContain(expected.batch.label);
      expect(message).toContain(JSON.stringify(expected.batch.commands, null, 2));
      expect(message).toContain("Target revision: 42");
      args.batch.label = "Replacement";
      args.batch.commands[0].payload.track = "other-track";
      args.batch.commands.push({ kind: "delete_track", payload: { track: "track-c" } });
      args.baseRevision = 99;
      args.source = "ai";
      args.actionId = "replacement";
      return true;
    });
    const result = await window.__TAURI_INTERNALS__!.invoke("confirm_destructive", args);
    expect(confirm).toHaveBeenCalledOnce();
    expect(result).toEqual({ revision: 43 });
    expect(fetchMock).toHaveBeenCalledOnce();
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({
      batch: expected.batch, source: "ui", action_id: expected.actionId, base_revision: 42, approve: true,
    });
  });

  it.each([true, false, "yes", 1, null])("still asks the browser when caller supplies approve=%s", async (approve) => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    expect(await window.__TAURI_INTERNALS__!.invoke("confirm_destructive", { ...original(), approve })).toBeNull();
    expect(confirm).toHaveBeenCalledOnce();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("fails closed when browser confirmation is unavailable", async () => {
    vi.stubGlobal("confirm", undefined);
    expect(await window.__TAURI_INTERNALS__!.invoke("confirm_destructive", original())).toBeNull();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("fails closed when browser confirmation throws", async () => {
    vi.spyOn(window, "confirm").mockImplementation(() => { throw new Error("dialogs unavailable"); });
    expect(await window.__TAURI_INTERNALS__!.invoke("confirm_destructive", original())).toBeNull();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it.each([undefined, null, -1, 1.5, "42", Number.MAX_SAFE_INTEGER + 1])(
    "does not approve an invalid target revision %s", async (revision) => {
      const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
      await expect(window.__TAURI_INTERNALS__!.invoke("confirm_destructive", { ...original(), baseRevision: revision })).rejects.toThrow("revision");
      expect(confirm).not.toHaveBeenCalled();
      expect(fetchMock).not.toHaveBeenCalled();
    },
  );

});
