// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { AcpAgent } from "../../acp";
import { I18nProvider } from "../../i18n";
import { AcpSettingsSection } from "./AcpSettingsSection";

// @ts-expect-error React test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const ipc = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => ipc(...args) }));
const usageCalls = () => ipc.mock.calls.filter(([, args]) => /^usage/.test(args.request.action));
let container: HTMLDivElement;
let root: Root;

async function mount(agents?: Partial<Record<AcpAgent, boolean>>) {
  await act(async () => root.render(<I18nProvider initialLanguage="en"><AcpSettingsSection agents={agents} /></I18nProvider>));
}
function button(label: string, area: ParentNode = container) {
  const result = [...area.querySelectorAll("button")].find(b => (b.getAttribute("aria-label") || b.textContent) === label);
  if (!result) throw new Error(`No button: ${label}`);
  return result;
}

beforeEach(() => {
  ipc.mockReset();
  container = document.createElement("div"); document.body.append(container); root = createRoot(container);
  let installed = false;
  ipc.mockImplementation(async (_method, { request }) => {
    switch (request.action) {
      case "usage": case "usage_refresh": return { context: { used: 18240, size: 100000 }, quota_supported: true, meters: [{ pool: "Plan", label: "Weekly", used_percent: 47, resets_at: "2100-01-01T00:00:00Z" }] };
      case "update_adapter": installed = true; break;
    }
    return request.agent === "codex" ? { source: "managed", default_version: "2.2.2", active_version: "2.2.2", installed_version: installed ? "2.16.1" : null, update_version: installed ? null : "2.16.1" } : { source: "external", active_version: "1.2.3" };
  });
});
afterEach(() => { act(() => root.unmount()); container.remove(); });

it("never reads usage for a disconnected agent, including after rechecking versions or disconnecting", async () => {
  await mount();
  expect(container.querySelector("[data-testid^=acp-usage]")).toBeNull();
  await act(async () => button("Check adapter versions").click());
  expect(usageCalls()).toHaveLength(0);
  await mount({ codex: true });
  const usage = container.querySelector("[data-testid=acp-usage-codex]");
  expect(usage?.textContent).toContain("47% used");
  expect(usage?.textContent).toContain("18,240 / 100,000 tokens");
  expect(usage?.textContent).toContain("Resets");
  expect(container.querySelector("[data-testid=acp-usage-claude]")).toBeNull();
  expect(usageCalls().every(([, args]) => args.request.agent === "codex")).toBe(true);
  await mount({ codex: false });
  expect(container.querySelector("[data-testid^=acp-usage]")).toBeNull();
  const calls = usageCalls().length;
  await act(async () => button("Check adapter versions").click());
  expect(usageCalls()).toHaveLength(calls);
});

it("only updates a managed adapter after confirmation, without reconnecting", async () => {
  await mount({ codex: true });
  await act(async () => button("Update Codex adapter…").click());
  const dialog = container.querySelector('[role="dialog"]');
  expect(dialog).not.toBeNull();
  expect(ipc.mock.calls.some(([, args]) => args.request.action === "update_adapter")).toBe(false);
  await act(async () => button("Install update", dialog ?? container).click());
  expect(ipc.mock.calls.filter(([, args]) => args.request.action === "update_adapter")).toEqual([["acp_request", { request: { action: "update_adapter", agent: "codex", version: "2.16.1" } }]]);
  expect(container.textContent).toContain("Applies on next connection");
  expect(ipc.mock.calls.some(([, args]) => ["connect", "disconnect"].includes(args.request.action))).toBe(false);
});
