import { describe, expect, it } from "vitest";
import { applyAcpEvents, emptyAcpView } from "./acp";
const update = (value: object) => ({ type: "update", update: value });
describe("ACP conversation events", () => {
  it("keeps streamed messages and tool updates ordered without showing raw arguments", () => {
    const value = applyAcpEvents(emptyAcpView(), [
      update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: "調べ" } }),
      update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: "ます" } }),
      update({ sessionUpdate: "tool_call", toolCallId: "a", title: "曲を読む", status: "pending", rawInput: "SECRET" }),
      update({ sessionUpdate: "tool_call_update", toolCallId: "a", status: "completed" }),
      update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: "完了" } }),
    ]);
    expect(value.entries.map(e => e.text)).toEqual(["調べます", "曲を読む · completed", "完了"]);
    expect(JSON.stringify(value)).not.toContain("SECRET");
  });
  it("discards malformed permission options and expires permission on cancellation", () => {
    const value = applyAcpEvents(emptyAcpView(), [{ type: "permission", request_id: "1", tool: { title: "Read" }, options: [{ optionId: "once", name: "Allow once" }, { optionId: 10 }, null] }]);
    expect(value.permissions[0].options).toEqual([{ id: "once", name: "Allow once" }]);
    expect(applyAcpEvents(value, [{ type: "disconnected" }]).permissions).toEqual([]);
  });
  it("keeps login output separate and removes it when login ends", () => {
    const value = applyAcpEvents(emptyAcpView(), [{ type: "login_started" }, { type: "login_output", text: "\x1b[32mEnter code\x1b[0m" }]);
    expect(value.loginOutput).toBe("Enter code");
    expect(value.entries).toEqual([]);
    expect(applyAcpEvents(value, [{ type: "login_finished" }]).loginOutput).toBe("");
    const cancelled = applyAcpEvents(value, [{ type: "disconnected" }]);
    expect(cancelled.loginOutput).toBe("");
    expect(cancelled.loginRunning).toBe(false);
  });
});

describe("ACP model configuration", () => {
  it("uses live grouped choices and replaces stale options when the agent updates them", () => {
    const config = { configOptions: [{ id: "agent-model", category: "model", type: "select", currentValue: "fast", options: [{ group: "recommended", name: "Recommended", options: [{ value: "fast", name: "Fast" }] }] }] };
    const state = applyAcpEvents(emptyAcpView(), [update({ sessionUpdate: "config_option_update", ...config })]);
    expect(state.model).toEqual({ id: "agent-model", current: "fast", options: [{ value: "fast", name: "Fast", group: "Recommended" }] });
    expect(applyAcpEvents(state, [update({ sessionUpdate: "config_option_update", configOptions: [] })]).model).toBeNull();
  });
  it("ignores malformed model choices and preserves the reported authentication kind", () => {
    const state = applyAcpEvents(emptyAcpView(), [
      { type: "auth_status", kind: "account", label: "Subscription" },
      update({ sessionUpdate: "config_option_update", configOptions: [{ id: "model", type: "select", currentValue: "missing", options: [{ value: "a", name: "A" }] }] }),
    ]);
    expect(state.authKind).toBe("account");
    expect(state.model).toBeNull();
  });
});

describe("Float tool activity", () => {
  it("shows bounded dispatcher facts and suppresses duplicated MCP and approval wrappers", () => {
    const state = applyAcpEvents(emptyAcpView(), [
      update({ sessionUpdate: "tool_call", toolCallId: "mcp", title: "mcp.float-daw.create_midi_part", rawInput: { server: "float-daw", tool: "create_midi_part" } }),
      { type: "float_tool", id: "real", method: "create_midi_part", status: "in_progress", input: { name: "Drums", bars: "1-4", instrument: "Float Drums", notes: "SECRET" } },
      update({ sessionUpdate: "tool_call", toolCallId: "guardian_assessment:1", title: "Guardian Review" }),
      update({ sessionUpdate: "tool_call_update", toolCallId: "mcp", status: "completed" }),
      { type: "float_tool", id: "real", method: "create_midi_part", status: "completed", input: { name: "Drums", bars: "1-4", instrument: "Float Drums" }, outcome: { revision: 2, base_revision: 1, track_count: 1, note_count: 32, path: "/PRIVATE" } },
    ]);
    expect(state.entries).toHaveLength(1);
    expect(state.entries[0].status).toBe("completed");
    expect(state.entries[0].facts?.input.name).toBe("Drums");
    expect(state.entries[0].facts?.outcome.note_count).toBe(32);
    expect(JSON.stringify(state.entries)).not.toContain("SECRET");
    expect(JSON.stringify(state.entries)).not.toContain("PRIVATE");
  });
});
