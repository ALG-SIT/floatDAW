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
async function mount(onSettingsControllerChange?: React.ComponentProps<typeof ExternalPartnerPanel>["onSettingsControllerChange"], agent: import("../acp").AcpAgent = "claude") { await act(async () => { root.render(<I18nProvider initialLanguage="ja"><ExternalPartnerPanel agent={agent} active onBusy={() => {}} onSettingsControllerChange={onSettingsControllerChange} /></I18nProvider>); }); }
function button(label: string) { const element = [...container.querySelectorAll("button")].find(b => (b.textContent === label || b.getAttribute("aria-label") === label)); if (!element) throw new Error(label); return element; }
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

const modelSession = { sessionId: "s", configOptions: [{ id: "model", category: "model", type: "select", currentValue: "a", options: [{ value: "a", name: "Model A" }, { value: "b", name: "Model B" }] }] };
it("hides login choices after connecting and changes only the model acknowledged by the agent", async () => {
  let rejectModel = true;
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: { authMethods: [{ id: "login", name: "Subscription" }] }, session: modelSession, session_error: null });
    if (request.action === "poll") return Promise.resolve({ events: [], connected: true });
    if (request.action === "set_model") return rejectModel ? Promise.reject("Model unavailable") : Promise.resolve({ configOptions: modelSession.configOptions.map(option => ({ ...option, currentValue: "b" })) });
    return Promise.resolve({});
  });
  await mount();
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agentに接続").click());
  expect(container.querySelector(".acp-sign-in")).toBeNull();
  expect(button("Subscription").closest("details")?.open).toBe(false);
  expect(container.querySelector('[aria-label="参照する範囲"]')).toBeNull();
  const select = container.querySelector<HTMLSelectElement>('select[aria-label="モデル"]');
  if (!select) throw new Error("model picker");
  expect([...select.options].map(o => o.textContent)).toEqual(["Model A", "Model B"]);
  await act(async () => { select.value = "b"; select.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "set_model", connection: "c", config_id: "model", value: "b" } });
  expect(select.value).toBe("a");
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("Model unavailable");
  rejectModel = false;
  await act(async () => { select.value = "b"; select.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(select.value).toBe("b");
  const menu = container.querySelector<HTMLDetailsElement>(".acp-account-menu");
  const summary = menu?.querySelector("summary");
  if (!menu || !summary) throw new Error("account menu");
  await act(async () => { summary.click(); });
  expect(menu.open).toBe(true);
  const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  await act(async () => { summary.dispatchEvent(escape); });
  expect(menu.open).toBe(false);
  expect(escape.defaultPrevented).toBe(true);
});

it("exposes live ACP model controls to the Settings controller", async () => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession, session_error: null });
    if (request.action === "poll") return Promise.resolve({ events: [], connected: true });
    if (request.action === "set_model") return Promise.resolve({ configOptions: modelSession.configOptions.map(option => ({ ...option, currentValue: "b" })) });
    return Promise.resolve({});
  });
  const controllerRef: { current: import("../acp").AcpSettingsController | null } = { current: null };
  await mount(value => { controllerRef.current = value; });
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agentに接続").click());
  expect(controllerRef.current?.model?.current).toBe("a");
  await act(async () => controllerRef.current?.setModel("b"));
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "set_model", connection: "c", config_id: "model", value: "b" } });
  expect(controllerRef.current?.model?.current).toBe("b");
});

it("renders streamed tool work as a connected timeline with expandable status", async () => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession });
    if (request.action === "poll") return Promise.resolve({ connected: true, events: [{ type: "update", update: { sessionUpdate: "tool_call", toolCallId: "read", title: "get_project_overview", status: "completed" } }] });
    return Promise.resolve({});
  });
  await mount();
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agentに接続").click());
  expect(container.querySelectorAll(".partner-activity-list > li")).toHaveLength(1);
  expect(container.querySelector(".partner-activity")?.textContent).not.toContain("get_project_overview");
  expect(container.querySelector(".partner-activity details")?.hasAttribute("open")).toBe(false);
});

it("shows the musical target, input and observed result without opening technical details", async () => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession });
    if (request.action === "poll") return Promise.resolve({ connected: true, events: [{ type: "float_tool", id: "write", method: "create_midi_part", status: "completed", input: { name: "Drums", instrument: "Float Drums", bars: "1-4" }, outcome: { track_count: 2, note_count: 48, base_revision: 1, revision: 2 } }, { type: "float_tool", id: "measure", method: "analyze_audio", status: "completed", input: { track: "Bass" }, outcome: { frames: 384000, sample_rate: 48000, true_peak_dbtp: -11.06, integrated_lufs: -23.87, truncated: true } }] });
    return Promise.resolve({});
  });
  await mount();
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agentに接続").click());
  const timeline = container.querySelector(".partner-activity");
  expect(timeline?.querySelector("summary")?.textContent).toContain("Drums");
  expect(timeline?.querySelector(".partner-activity-detail")?.textContent).toContain("Float Drums · 1-4小節");
  expect(timeline?.textContent).toContain("2トラック · 48音符");
  expect(timeline?.querySelector("details")?.open).toBe(false);
  expect(timeline?.textContent).toContain("8.00 s · -11.06 dBTP · -23.87 LUFS");
  expect(timeline?.textContent).toContain("音声の測定 · Bass");
  expect(timeline?.textContent).toContain("範囲");
});

it("offers live ACP slash commands, plans and non-model settings", async () => {
  const configOptions = [
    ...modelSession.configOptions,
    { id: "reasoning", name: "Reasoning", category: "reasoning", type: "select", currentValue: "medium", options: [{ value: "medium", name: "Medium" }, { value: "high", name: "High" }] },
  ];
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: { sessionId: "s", configOptions } });
    if (request.action === "poll") return Promise.resolve({ connected: true, events: [
      { type: "update", update: { sessionUpdate: "available_commands_update", availableCommands: [{ name: "review", description: "Review the project", input: { hint: "Focus on arrangement" } }] } },
      { type: "update", update: { sessionUpdate: "plan", entries: [{ content: "Inspect the mix", status: "in_progress" }] } },
    ] });
    if (request.action === "set_config") return Promise.resolve({ configOptions: configOptions.map(option => option.id === "reasoning" ? { ...option, currentValue: "high" } : option) });
    return Promise.resolve({});
  });
  await mount();
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agentに接続").click());
  expect(container.querySelector(".acp-plan")?.textContent).toContain("Inspect the mix");
  const prompt = container.querySelector("textarea"); if (!prompt) throw new Error("prompt composer");
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
    setter?.call(prompt, "/rev");
    prompt.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(container.querySelector(".acp-command-menu")?.textContent).toContain("/review");
  const composingEnter = new KeyboardEvent("keydown", { key: "Enter", keyCode: 229, isComposing: true, bubbles: true, cancelable: true });
  await act(async () => prompt.dispatchEvent(composingEnter));
  expect(composingEnter.defaultPrevented).toBe(true);
  expect(prompt.value).toBe("/rev");
  await act(async () => prompt.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", bubbles: true })));
  const option = container.querySelector<HTMLButtonElement>('.acp-command-menu [role="option"]');
  if (!option) throw new Error("command option");
  const choose = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
  await act(async () => prompt.dispatchEvent(choose));
  expect(choose.defaultPrevented).toBe(true);
  expect(prompt.value).toBe("/review ");
  expect(container.querySelector(".acp-argument-hint")?.textContent).toBe("Focus on arrangement");
  const reasoning = container.querySelector<HTMLSelectElement>('select[aria-label="Reasoning"]');
  if (!reasoning) throw new Error("reasoning selector");
  await act(async () => { reasoning.value = "high"; reasoning.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "set_config", connection: "c", config_id: "reasoning", value: "high" } });
});

it("resumes sessions only when advertised and explains that ACP resume does not replay history", async () => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "opaque-connection", session_id: "active-session", initialize: { agentCapabilities: { sessionCapabilities: { list: {}, resume: {} } } }, session: modelSession });
    if (request.action === "list_sessions") return Promise.resolve({ supported: true, sessions: [{ sessionId: "active-session", title: "Current" }, { sessionId: "older-session", title: "Earlier" }] });
    if (request.action === "load_session") return Promise.resolve({ configOptions: [] });
    if (request.action === "poll") return Promise.resolve({ events: [], connected: true });
    return Promise.resolve({});
  });
  await mount();
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agentに接続").click());
  const select = container.querySelector<HTMLSelectElement>('select[aria-label="会話履歴"]');
  if (!select) throw new Error("session picker");
  await act(async () => { select.value = "older-session"; select.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "load_session", connection: "opaque-connection", session_id: "older-session" } });
  expect(container.querySelector(".acp-history-unavailable")?.textContent).toContain("以前のメッセージがありません");
});

it("does not reopen editors from legacy poll events after the backend owns opening", async () => {
  mockInvoke.mockImplementation((command: string, { request }: { request?: { action?: string } }) => {
    if (command === "open_plugin_editor") return Promise.resolve({ opened: true });
    if (request?.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession });
    if (request?.action === "poll") return Promise.resolve({ connected: true, events: [{ type: "plugin_editor", instance_id: "instance-1" }] });
    return Promise.resolve({});
  });
  await mount();
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agentに接続").click());
  expect(mockInvoke).not.toHaveBeenCalledWith("open_plugin_editor", expect.anything());
});

it("keeps drafts editable while working and reconnects the same conversation after a failed turn", async () => {
  let finish: (value: { stopReason: string }) => void = () => {};
  let reject: (reason: string) => void = () => {};
  let connected = true;
  let connects = 0;
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") { connected = true; return Promise.resolve({ connection: `c${++connects}`, session_id: "s", initialize: { agentCapabilities: { sessionCapabilities: { resume: {} } } }, session: modelSession }); }
    if (request.action === "poll") return Promise.resolve({ events: [], connected });
    if (request.action === "prompt") return new Promise((resolve, fail) => { finish = resolve; reject = fail; });
    if (request.action === "load_session") return Promise.resolve(modelSession);
    return Promise.resolve({});
  });
  await mount();
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agentに接続").click());
  const input = container.querySelector("textarea")!;
  const type = async (text: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await type("First request");
  await act(async () => button("送信").click());
  expect(input.disabled).toBe(false);
  await type("Next request");
  await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
  expect(mockInvoke.mock.calls.filter(call => call[1]?.request.action === "prompt")).toHaveLength(1);
  connected = false;
  await act(async () => reject("Agent request timed out or disconnected"));
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 300)); });
  expect(input.disabled).toBe(false);
  expect(input.value).toBe("Next request");
  expect(button("送信").disabled).toBe(true);
  await act(async () => button("再接続").click());
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "load_session", connection: "c2", session_id: "s" } });
  expect(container.textContent).toContain("First request");
  expect(input.value).toBe("Next request");
  expect(button("送信").disabled).toBe(false);
  await act(async () => button("送信").click());
  await act(async () => finish({ stopReason: "end_turn" }));
  expect(mockInvoke.mock.calls.filter(call => call[1]?.request.action === "prompt")).toHaveLength(2);
  expect(input.disabled).toBe(false);
  await type("Third request");
  expect(button("送信").disabled).toBe(false);
});

it("exposes reconnect after polling fails and retains a draft if reconnect fails", async () => {
  let connects = 0;
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return ++connects === 1 ? Promise.resolve({ connection: "c", session_id: "s", initialize: {}, session: modelSession }) : Promise.reject("Agent unavailable");
    if (request.action === "poll") return Promise.reject("Polling failed");
    if (request.action === "disconnect") return Promise.reject("ACP connection is no longer active");
    return Promise.resolve({});
  });
  await mount();
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agentに接続").click());
  const input = container.querySelector("textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(input, "Keep this draft");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(button("送信").disabled).toBe(true);
  await act(async () => button("再接続").click());
  expect(input.value).toBe("Keep this draft");
  expect(input.disabled).toBe(false);
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("Agent unavailable");
  expect(button("Claude Agentに接続").disabled).toBe(false);
});

it("renders correct onboarding and connects with antigravity and opencode agents", async () => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string; agent?: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession, session_error: null });
    if (request.action === "poll") return Promise.resolve({ events: [], connected: true });
    return Promise.resolve({});
  });

  await mount(undefined, "antigravity");
  expect(button("Antigravityに接続").disabled).toBe(true);
  const checkboxAntigravity = container.querySelector("input");
  if (!checkboxAntigravity) throw new Error("checkbox");
  await act(async () => checkboxAntigravity.click());
  await act(async () => button("Antigravityに接続").click());
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "connect", agent: "antigravity", cloud_consent: true } });

  act(() => root.unmount());
  root = createRoot(container);

  await mount(undefined, "opencode");
  expect(button("OpenCodeに接続").disabled).toBe(true);
  const checkboxOpencode = container.querySelector("input");
  if (!checkboxOpencode) throw new Error("checkbox");
  await act(async () => checkboxOpencode.click());
  await act(async () => button("OpenCodeに接続").click());
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "connect", agent: "opencode", cloud_consent: true } });
});

it("displays safe rate limit error with reset time and does not suggest re-login", async () => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") {
      return Promise.resolve({
        connection: "c",
        initialize: {},
        session: null,
        session_error: "Agent usage limit reached (resets at 1729684800). Please try again later.",
      });
    }
    if (request.action === "poll") return Promise.resolve({ events: [], connected: true });
    return Promise.resolve({});
  });

  await mount();
  const checkbox = container.querySelector("input");
  if (!checkbox) throw new Error("checkbox");
  await act(async () => checkbox.click());
  await act(async () => button("Claude Agentに接続").click());

  const alert = container.querySelector('[role="alert"]');
  expect(alert?.textContent).toContain("Agent usage limit reached");
  expect(alert?.textContent).toContain("1729684800");
  expect(alert?.textContent?.toLowerCase()).not.toContain("login");
  expect(container.textContent).not.toContain("ログインが必要です");
});

it("displays safe generic error for unknown failures without asserting login problem", async () => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") {
      return Promise.resolve({
        connection: "c",
        initialize: {},
        session: null,
        session_error: "Agent request failed. An unexpected error occurred.",
      });
    }
    if (request.action === "poll") return Promise.resolve({ events: [], connected: true });
    return Promise.resolve({});
  });

  await mount();
  const checkbox = container.querySelector("input");
  if (!checkbox) throw new Error("checkbox");
  await act(async () => checkbox.click());
  await act(async () => button("Claude Agentに接続").click());

  const alert = container.querySelector('[role="alert"]');
  expect(alert?.textContent).toBe("Agent request failed. An unexpected error occurred.");
  expect(alert?.textContent?.toLowerCase()).not.toContain("login");
  expect(container.textContent).not.toContain("ログインが必要です");
});

it("renders measurement revision scope fidelity and clipping instead of unlabeled peak alone", async () => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession });
    if (request.action === "poll") return Promise.resolve({ connected: true, events: [{ type: "float_tool", id: "scope", method: "analyze_audio", status: "completed", input: {}, outcome: {
      render_scope: "isolated_clip", measurement_revision: 17, observed_revision: 19, range: { start_sample: 48000, end_sample: 144000 }, project_end_sample: 240000,
      fidelity: { status: "degraded" }, clipping_interval_count: 2, full_project_analysis: false, true_peak_dbtp: 6.3
    } }] });
    return Promise.resolve({});
  });
  await mount();
  await act(async () => container.querySelector("input")?.click());
  await act(async () => button("Claude Agent\u306b\u63a5\u7d9a").click());
  expect(container.textContent).toContain("scope isolated clip");
  expect(container.textContent).toContain("measurement r17");
  expect(container.textContent).toContain("range 48000\u2013144000 samples");
  expect(container.textContent).toContain("fidelity degraded");
  expect(container.textContent).toContain("clipping 2");
  expect(container.textContent).toContain("partial project");
});
