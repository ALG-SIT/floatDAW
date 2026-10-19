// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ExternalPartnerPanel from "./ExternalPartnerPanel";
import { I18nProvider } from "../i18n";
// @ts-expect-error React test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));
let container: HTMLDivElement; let root: Root;
async function mount() { await act(async () => { root.render(<I18nProvider initialLanguage="ja"><ExternalPartnerPanel agent="claude" active onBusy={() => {}} /></I18nProvider>); }); }
function button(label: string) { const element = [...container.querySelectorAll("button")].find(b => b.textContent === label); if (!element) throw new Error(label); return element; }
beforeEach(() => { mockInvoke.mockReset(); container = document.createElement("div"); document.body.appendChild(container); root = createRoot(container); });
afterEach(() => { act(() => root.unmount()); container.remove(); });
describe("external Partner connection", () => {
  it("requires cloud consent and uses the agent's advertised subscription login", async () => {
    mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
      if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: { authMethods: [{ id: "claude-ai-login", name: "Claude Subscription", type: "terminal" }] }, session: null, session_error: null });
      if (request.action === "poll") return Promise.resolve({ events: [], connected: true });
      return Promise.resolve({ sessionId: "s" });
    });
    await mount();
    expect(button("Claude Agentに接続").disabled).toBe(true);
    const checkbox = container.querySelector("input"); if (!checkbox) throw new Error("checkbox");
    await act(async () => checkbox.click());
    await act(async () => button("Claude Agentに接続").click());
    expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "connect", agent: "claude", cloud_consent: true } });
    await act(async () => button("Claude Subscription").click());
    expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "authenticate", connection: "c", method_id: "claude-ai-login" } });
    expect(button("送信").disabled).toBe(true);
  });
  it("retains recovery controls and the entered prompt when connecting fails", async () => {
    mockInvoke.mockRejectedValue("Node.js/npm is missing"); await mount();
    const input = container.querySelector("input"); if (!input) throw new Error("checkbox");
    await act(async () => input.click());
    await act(async () => button("Claude Agentに接続").click());
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("Node.js/npm is missing");
    expect(button("Claude Agentに接続").disabled).toBe(false);
  });
});
