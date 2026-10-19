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
