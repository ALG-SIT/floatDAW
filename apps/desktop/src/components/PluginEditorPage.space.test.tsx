// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { PluginEditorPage } from "./PluginEditorPage";
import { I18nProvider } from "../i18n";

// @ts-expect-error React act environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => mockInvoke(...a) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/api/webviewWindow", () => ({ getCurrentWebviewWindow: () => ({ close: vi.fn() }) }));

let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
beforeEach(async () => {
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string) => cmd === "get_plugin_editor_state"
    ? { instance_id: "i", name: "Float Compressor", plugin_id: { backend: "builtin", id: "float.comp" }, enabled: true, revision: 1, sample_rate: 48000, media_slots: [], parameters: [] }
    : null);
  container = document.createElement("div"); document.body.append(container); root = createRoot(container);
  await act(async () => root.render(<I18nProvider initialLanguage="en"><PluginEditorPage instanceId="i" meterIntervalMs={0} /></I18nProvider>));
});
afterEach(async () => { await act(async () => root.unmount()); container.remove(); });
const toggleRequests = () => mockInvoke.mock.calls.filter(c => c[0] === "transport_toggle");
const press = async (target: EventTarget, init: KeyboardEventInit = {}) => {
  const e = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "Space", key: " ", ...init });
  await act(async () => { target.dispatchEvent(e); await new Promise(resolve => setTimeout(resolve, 5)); });
  return e;
};

it("Space in the detached editor asks the main window to toggle transport exactly once", async () => {
  const e = await press(document.body);
  expect(toggleRequests()).toHaveLength(1);
  expect(e.defaultPrevented).toBe(true);
  await press(document.body);
  expect(toggleRequests()).toHaveLength(2);
});

it("Space in the editor reaches the owner even when a child stops propagation", async () => {
  const child = document.createElement("div"); child.tabIndex = 0; container.append(child);
  child.addEventListener("keydown", ev => ev.stopPropagation());
  await press(child);
  expect(toggleRequests()).toHaveLength(1);
});

it("Space in the editor's text fields, repeat, IME and consumed events never emit", async () => {
  const input = document.createElement("input"); container.append(input);
  expect((await press(input)).defaultPrevented).toBe(false);
  await press(document.body, { repeat: true });
  await press(document.body, { isComposing: true });
  await press(document.body, { keyCode: 229 });
  const button = document.createElement("button"); container.append(button);
  button.setAttribute("data-space-owner", "");
  await press(button);
  expect(toggleRequests()).toHaveLength(0);
});
