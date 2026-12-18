// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { I18nProvider } from "../i18n";
import { SaveStatus, type SaveStatusProps } from "./SaveStatus";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const base: SaveStatusProps = {
  saving: false,
  capturing: false,
  hasUnsavedChanges: false,
  pluginStateIncomplete: false,
  pluginStateDeferred: false,
  savedAt: new Date(2026, 11, 18, 16, 5).getTime(),
  songUnchangedSinceSave: true,
};

let root: Root | null = null;
let host: HTMLElement | null = null;

async function render(props: Partial<SaveStatusProps>) {
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root!.render(<I18nProvider initialLanguage="en"><SaveStatus {...base} {...props} /></I18nProvider>));
  return host.querySelector<HTMLElement>(".status-save")!;
}

afterEach(async () => {
  await act(async () => root?.unmount());
  host?.remove();
  root = null;
  host = null;
});

describe("SaveStatus", () => {
  it("splits a saved song from plug-in state deferred until stop, with the save time", async () => {
    const el = await render({ pluginStateDeferred: true, hasUnsavedChanges: true });
    expect(el.classList.contains("status-save-split")).toBe(true);
    expect(el.querySelector("[role=status]")?.textContent).toBe("Song saved");
    expect(el.querySelector("time")?.textContent).toBe("16:05");
    expect(el.querySelector(".status-save-deferred")?.textContent).toBe("Plug-in settings save after stop");
    // 曲は保存済みなので、未保存の強調は付けない。
    expect(el.querySelector(".status-save-pending")).toBeNull();
  });

  it("still reports unsaved edits when the song changed after the deferred save", async () => {
    // バックエンドの has_unsaved_changes は延期中のプラグイン状態でも true になる。曲の変更は保存時リビジョンで見分ける。
    const el = await render({ pluginStateDeferred: true, hasUnsavedChanges: true, songUnchangedSinceSave: false });
    expect(el.textContent).toBe("Plug-in save pending");
    expect(el.querySelector(".status-save-pending")).not.toBeNull();
    expect(el.querySelector(".status-save-deferred")).toBeNull();
  });

  it("keeps the incomplete and saving states ahead of the split view", async () => {
    expect((await render({ pluginStateDeferred: true, pluginStateIncomplete: true })).textContent).toBe("Plug-in save incomplete");
  });

  it("does not claim the song is saved when this session never saved it", async () => {
    const el = await render({ pluginStateDeferred: true, hasUnsavedChanges: true, savedAt: null });
    expect(el.textContent).toBe("Plug-in save pending");
  });

  it("keeps the plain Saved and Unsaved displays", async () => {
    expect((await render({})).textContent).toBe("Saved16:05");
    await act(async () => root?.unmount());
    host?.remove();
    expect((await render({ hasUnsavedChanges: true })).textContent).toBe("Unsaved");
  });
});
