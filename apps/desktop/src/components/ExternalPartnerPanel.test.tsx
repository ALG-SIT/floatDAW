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
beforeEach(() => { localStorage.clear(); mockInvoke.mockReset(); container = document.createElement("div"); document.body.appendChild(container); root = createRoot(container); });
afterEach(() => { act(() => root.unmount()); container.remove(); });
describe("external Partner connection", () => {
  it("connects on explicit user action without a consent checkbox and retains subscription login", async () => {
    mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
      if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: { authMethods: [{ id: "claude-ai-login", name: "Claude Subscription", type: "terminal" }] }, session: null, session_error: null });
      if (request.action === "poll") return Promise.resolve({ events: [], connected: true });
      return Promise.resolve({ sessionId: "s" });
    });
    await mount();
    expect(button("Claude Agentに接続").disabled).toBe(false);
    expect(container.querySelector('input[type="checkbox"]')).toBeNull();
    expect(mockInvoke).not.toHaveBeenCalled();
    await act(async () => button("Claude Agentに接続").click());
    expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "connect", agent: "claude" } });
    await act(async () => button("Claude Subscription").click());
    expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "authenticate", connection: "c", method_id: "claude-ai-login" } });
    expect(button("送信").disabled).toBe(true);
  });
  it("retains recovery controls and the entered prompt when connecting fails", async () => {
    mockInvoke.mockRejectedValue("Node.js/npm is missing"); await mount();

    await act(async () => button("Claude Agentに接続").click());
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("Node.js/npm is missing");
    expect(button("Claude Agentに接続").disabled).toBe(false);
  });
  it("shows the first-use Antigravity download while connecting and hides it once connected", async () => {
    let finish: (value: unknown) => void = () => {};
    let status = { phase: "downloading", downloaded: 120 * 1024 * 1024, total: 446 * 1024 * 1024 };
    mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
      if (request.action === "connect") return new Promise(resolve => { finish = resolve; });
      if (request.action === "setup_status") return Promise.resolve(status);
      if (request.action === "poll") return Promise.resolve({ events: [], connected: true });
      return Promise.resolve({});
    });
    await mount(undefined, "antigravity");
    await act(async () => button("Antigravityに接続").click());
    expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "setup_status", agent: "antigravity" } });
    expect(container.querySelector(".acp-setup-progress")?.textContent).toContain("Antigravityをダウンロード中（初回のみ）… 120 / 446 MB");
    expect(container.querySelector<HTMLProgressElement>(".acp-setup-progress progress")?.value).toBe(120 * 1024 * 1024);
    status = { phase: "extracting", downloaded: 0, total: 0 };
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 600)); });
    expect(container.querySelector(".acp-setup-progress")?.textContent).toContain("Antigravityを展開中");
    await act(async () => finish({ connection: "c", initialize: {}, session: null, session_error: null }));
    expect(container.querySelector(".acp-setup-progress")).toBeNull();
  });
  it("stops asking for download progress after a failed connect", async () => {
    mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
      if (request.action === "connect") return new Promise((_resolve, reject) => setTimeout(() => reject("Cannot download the Antigravity server."), 50));
      return Promise.resolve({ phase: "downloading", downloaded: 1, total: 2 });
    });
    await mount(undefined, "antigravity");
    await act(async () => button("Antigravityに接続").click());
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 100)); });
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("Cannot download");
    expect(container.querySelector(".acp-setup-progress")).toBeNull();
    const calls = mockInvoke.mock.calls.filter(call => call[1]?.request.action === "setup_status").length;
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 1200)); });
    expect(mockInvoke.mock.calls.filter(call => call[1]?.request.action === "setup_status").length).toBe(calls);
  });
  it("does not ask other agents for download progress", async () => {
    mockInvoke.mockImplementation(() => new Promise(() => {}));
    await mount();
    await act(async () => button("Claude Agentに接続").click());
    expect(mockInvoke.mock.calls.some(call => call[1]?.request.action === "setup_status")).toBe(false);
  });
});

it("still requires an explicit tool permission choice after connecting without a consent checkbox", async () => {
  let polled = false;
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession });
    if (request.action === "poll") {
      const events = polled ? [] : [{ type: "permission", request_id: "review", tool: { title: "Run external tool", rawInput: { command: "example" } }, options: [{ optionId: "deny", name: "Deny once" }, { optionId: "allow", name: "Allow once" }] }];
      polled = true;
      return Promise.resolve({ connected: true, events });
    }
    return Promise.resolve({});
  });
  await mount();
  await act(async () => button("Claude Agentに接続").click());
  expect(container.querySelector(".acp-permission")?.textContent).toContain("Run external tool");
  expect(mockInvoke.mock.calls.filter(call => call[1]?.request.action === "permission")).toHaveLength(0);
  await act(async () => button("Deny once").click());
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "permission", connection: "c", request_id: "review", option_id: "deny" } });
  expect(container.querySelector(".acp-permission")).toBeNull();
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

  await act(async () => button("Claude Agentに接続").click());
  expect(container.querySelector(".acp-sign-in")).toBeNull();
  expect(button("Subscription").closest("details")?.open).toBe(false);
  expect(container.querySelector('[aria-label="参照する範囲"]')).toBeNull();
  expect(button("Model A").getAttribute("aria-pressed")).toBe("true");
  await act(async () => button("Model B").click());
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "set_model", connection: "c", config_id: "model", value: "b" } });
  expect(button("Model A").getAttribute("aria-pressed")).toBe("true");
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("Model unavailable");
  rejectModel = false;
  await act(async () => button("Model B").click());
  expect(button("Model B").getAttribute("aria-pressed")).toBe("true");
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
  await act(async () => button("高").click());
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
  expect(button("Antigravityに接続").disabled).toBe(false);

  await act(async () => button("Antigravityに接続").click());
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "connect", agent: "antigravity" } });

  act(() => root.unmount());
  root = createRoot(container);

  await mount(undefined, "opencode");
  expect(button("OpenCodeに接続").disabled).toBe(false);

  await act(async () => button("OpenCodeに接続").click());
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "connect", agent: "opencode" } });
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

  await act(async () => button("Claude Agent\u306b\u63a5\u7d9a").click());
  expect(container.textContent).toContain("scope isolated clip");
  expect(container.textContent).toContain("measurement r17");
  expect(container.textContent).toContain("observed r19");
  expect(container.textContent).not.toContain("measurement r19");
  expect(container.textContent).toContain("range 48000\u2013144000 samples");
  expect(container.textContent).toContain("fidelity degraded");
  expect(container.textContent).toContain("clipping 2");
  expect(container.textContent).toContain("partial project");
  expect(container.textContent).not.toContain("persisted record");
  expect(container.textContent).not.toContain("not reverified");
});

it.each([
  { method: "get_analysis_job_status", recovered: true, source: "persisted_record" },
  { method: "get_analysis_job_status", recovered: false, source: "worker_output" },
  { method: "start_analysis_job", recovered: true, source: "persisted_record" },
  { method: "start_analysis_job", recovered: false, source: "worker_output" },
])("renders analysis provenance through poll for $method recovered=$recovered", async ({ method, recovered, source }) => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession });
    if (request.action === "poll") return Promise.resolve({ connected: true, events: [{
      type: "float_tool", id: "analysis", method, status: "completed", input: { job_id: "PRIVATE_JOB" }, outcome: {
        recovered, result_source: source, ...(recovered ? { result_verification: "not_reverified" } : {}),
        measurement_revision: 17, observed_revision: 19, render_scope: "project_mix",
        range: { start_sample: 0, end_sample: 144000 }, fidelity: { status: "full" }, clipping_interval_count: 0,
        true_peak_dbtp: -1.5, job_id: "PRIVATE_JOB", path: "/PRIVATE_PATH",
      },
    }] });
    return Promise.resolve({});
  });
  await mount();

  await act(async () => button("Claude Agentに接続").click());
  const timeline = container.querySelector(".partner-activity");
  if (recovered) expect(timeline?.textContent).toContain("persisted record · not reverified");
  else {
    expect(timeline?.textContent).not.toContain("persisted record");
    expect(timeline?.textContent).not.toContain("not reverified");
  }
  expect(timeline?.querySelector("summary")?.textContent).toContain("ミックス");
  expect(timeline?.textContent).toContain("measurement r17 · observed r19");
  expect(timeline?.textContent).not.toContain("measurement r19");
  expect(timeline?.textContent).toContain("scope project mix");
  expect(timeline?.textContent).toContain("range 0–144000 samples");
  expect(timeline?.textContent).toContain("fidelity full · clipping 0");
  expect(timeline?.textContent).toContain("-1.50 dBTP");
  expect(timeline?.textContent).not.toContain("PRIVATE");
});


const lifecycleCases = [
  { lifecycle: "pending", style: "running", label: "ミックス解析の状態を確認中" },
  { lifecycle: "running", style: "running", label: "ミックスを測定中" },
  { lifecycle: "failed", style: "failed", label: "ミックスを測定できませんでした" },
  { lifecycle: "interrupted", style: "failed", label: "ミックス解析が中断されました" },
  ...[undefined, null, 1, {}, "unknown", "/private/SECRET"].map(lifecycle => ({ lifecycle, style: "running", label: "ミックス解析の状態を確認中" })),
];
it.each(["start_analysis_job", "get_analysis_job_status"].flatMap(method => [
  ...lifecycleCases.map(value => ({ method, recovered: false, measured: false, ...value })),
  ...[false, true].map(recovered => ({ method, recovered, lifecycle: "completed", style: "ok", measured: method === "get_analysis_job_status",
    label: method === "start_analysis_job" ? "ミックス解析ジョブを受理しました" : "ミックスを測定しました" })),
  { method, recovered: false, lifecycle: "completed", style: method === "start_analysis_job" ? "ok" : "running", measured: false,
    label: method === "start_analysis_job" ? "ミックス解析ジョブを受理しました" : "ミックス解析の状態を確認中", noResult: true },
]))("poll renders $method lifecycle=$lifecycle recovered=$recovered noResult=$noResult", async ({ method, lifecycle, recovered, style, label, measured, ...options }) => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession });
    if (request.action === "poll") return Promise.resolve({ connected: true, events: [{ type: "float_tool", id: "job", method, status: "completed", outcome: {
      status: lifecycle, recovered, result_source: recovered ? "persisted_record" : "worker_output",
      ...(recovered ? { result_verification: "not_reverified" } : {}),
      ...("noResult" in options ? {} : { measurement_revision: 17, observed_revision: 19 }),
    } }] });
    return Promise.resolve({});
  });
  await mount();

  await act(async () => button("Claude Agentに接続").click());
  const step = container.querySelector(".partner-activity-step");
  expect(step?.getAttribute("data-status")).toBe(style);
  expect(step?.querySelector("summary")?.textContent).toContain(label);
  expect(step?.querySelector("summary")?.textContent?.includes("ミックスを測定しました")).toBe(measured);
  if (recovered) expect(step?.textContent).toContain("persisted record · not reverified");
  if (measured) expect(step?.textContent).toContain("measurement r17 · observed r19");
  expect(step?.textContent).not.toContain("SECRET");
});


it.each([
  { method: "analyze_audio", label: "音声の測定" },
  { method: "analyze_project", label: "ミックスを測定しました" },
])("preserves synchronous $method completion through poll", async ({ method, label }) => {
  mockInvoke.mockImplementation((_command: string, { request }: { request: { action: string } }) => {
    if (request.action === "connect") return Promise.resolve({ connection: "c", initialize: {}, session: modelSession });
    if (request.action === "poll") return Promise.resolve({ connected: true, events: [{ type: "float_tool", id: "sync", method, status: "completed",
      outcome: { status: "failed", measurement_revision: 17, observed_revision: 19, true_peak_dbtp: -1.5 } }] });
    return Promise.resolve({});
  });
  await mount();

  await act(async () => button("Claude Agentに接続").click());
  const step = container.querySelector(".partner-activity-step");
  expect(step?.getAttribute("data-status")).toBe("ok");
  expect(step?.querySelector("summary")?.textContent).toContain(label);
  expect(step?.textContent).toContain("measurement r17 · observed r19");
  expect(step?.textContent).toContain("-1.50 dBTP");
});
it("restarts OpenCode to apply a launch policy without changing build/plan", async () => {
  let count = 0;
  mockInvoke.mockImplementation(async (_, { request }) => {
    if (request.action === "connect") return { connection: `c${++count}`, initialize: {}, session: modelSession };
    return { events: [], connected: true };
  });
  await mount(undefined, "opencode");
  await act(async () => button("OpenCodeに接続").click());
  await act(async () => button("編集は自動").click());
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "disconnect", connection: "c1" } });
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "connect", agent: "opencode", opencode_permission: "edits" } });
  expect(button("編集は自動").getAttribute("aria-pressed")).toBe("true");
});
it("uses set_mode when only legacy modes are advertised", async () => {
  const modes = { currentModeId: "default", availableModes: [{ id: "default", name: "Default" }, { id: "yolo", name: "YOLO" }] };
  mockInvoke.mockImplementation(async (_, { request }) => {
    if (request.action === "connect") return { connection: "c", initialize: {}, session: { ...modelSession, modes } };
    return { events: [], connected: true };
  });
  await mount(undefined, "antigravity");
  await act(async () => button("Antigravityに接続").click());
  await act(async () => button("すべて自動").click());
  expect(mockInvoke).toHaveBeenCalledWith("acp_request", { request: { action: "set_mode", connection: "c", value: "yolo" } });
  expect(button("すべて自動").getAttribute("aria-pressed")).toBe("true");
});
