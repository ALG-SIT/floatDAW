// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it } from "vitest";
import { AcpPermissionCard } from "./AcpPermissionCard";
import { I18nProvider } from "../i18n";
// @ts-expect-error React test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

it("shows unrecognized input instead of claiming the agent sent no details", async () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  const item = { id: "r", title: "", kind: "edit", command: "", locations: [], description: "", diffs: [],
    extra: [{ key: "file_path", value: "song.txt" }, { key: "new_string", value: "new" }], options: [{ id: "ok", name: "Allow", kind: "allow_once" }] };
  await act(async () => { root.render(<I18nProvider initialLanguage="ja"><AcpPermissionCard item={item} answer={async () => {}} /></I18nProvider>); });
  const extra = container.querySelector<HTMLDetailsElement>(".acp-permission-extra");
  expect(extra?.open).toBe(true);
  expect(extra?.textContent).toContain("file_path");
  expect(extra?.textContent).toContain("song.txt");
  expect(container.textContent).not.toContain("エージェントが詳細を送っていません");
  act(() => root.unmount());
});
