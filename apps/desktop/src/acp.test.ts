// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import {
  ACP_AGENTS,
  acpAgentLabel,
  acpCommands,
  acpConfigs, acpModel,
  applyAcpEvents,
  emptyAcpView,
  isAcpAgent,
  isPartnerBackend,
  readPartnerBackendPreference,
  writePartnerBackendPreference,
} from "./acp";
const update = (value: object) => ({ type: "update", update: value });
describe("ACP conversation events", () => {
  it("replays a streamed update without mutating earlier renders or session history", () => {
    for (const messageId of [undefined, "codex-message"]) {
      const chunk = (text: string) => update({ sessionUpdate: "agent_message_chunk", messageId, content: { type: "text", text } });
      const previous = applyAcpEvents(emptyAcpView(), [chunk("確認")]);
      const savedHistory = previous.entries;
      const first = applyAcpEvents(previous, [chunk("します")]);
      const replay = applyAcpEvents(previous, [chunk("します")]);
      expect(savedHistory[0].text).toBe("確認");
      expect(first.entries[0].text).toBe("確認します");
      expect(replay).toEqual(first);
      const next = applyAcpEvents(first, [chunk("。")]);
      expect(next.entries[0].text).toBe("確認します。");
      expect(first.entries[0].text).toBe("確認します");
    }
  });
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

  it("renders only bounded image/audio content and marks unknown or oversized types", () => {
    const state = applyAcpEvents(emptyAcpView(), [
      update({ sessionUpdate: "agent_message_chunk", messageId: "m", content: { type: "image", mimeType: "image/png", data: "aGVsbG8=" } }),
      update({ sessionUpdate: "agent_message_chunk", messageId: "m", content: { type: "audio", mimeType: "audio/wav", data: "d2F2" } }),
      update({ sessionUpdate: "agent_message_chunk", messageId: "m", content: { type: "video", data: "secret" } }),
      update({ sessionUpdate: "agent_message_chunk", messageId: "big", content: { type: "image", mimeType: "image/png", data: "a".repeat(1_000_001) } }),
    ]);
    expect(state.entries).toHaveLength(2);
    expect((state.entries[0] as { media?: unknown[] }).media).toHaveLength(2);
    expect((state.entries[0] as { unsupported?: boolean }).unsupported).toBe(true);
    expect((state.entries[1] as { unsupported?: boolean }).unsupported).toBe(true);
    expect(JSON.stringify(state)).not.toContain("secret");
  });

  it("keeps settled job status bounded and separate from quality verification", () => {
    const state = applyAcpEvents(emptyAcpView(), [{ type: "settled", result: { settled: false, failed: true, pending_imports: 2, export_pending: true, revision: 14, jobs: [{ arbitrary: "private" }] } }]);
    expect(state.settled).toEqual({ settled: false, failed: true, pendingImports: 2, exportPending: true, revision: 14 });
    expect(JSON.stringify(state)).not.toContain("private");
  });
});

describe("ACP model configuration", () => {
  it("uses live grouped choices and replaces stale options when the agent updates them", () => {
    const config = { configOptions: [{ id: "agent-model", category: "model", type: "select", currentValue: "fast", options: [{ group: "recommended", name: "Recommended", options: [{ value: "fast", name: "Fast" }] }] }] };
    const state = applyAcpEvents(emptyAcpView(), [update({ sessionUpdate: "config_option_update", ...config })]);
    expect(state.model).toEqual({ id: "agent-model", current: "fast", options: [{ value: "fast", name: "Fast", group: "Recommended" }] });
    expect(applyAcpEvents(state, [update({ sessionUpdate: "config_option_update", configOptions: [] })]).model).toBeNull();
  });
  it("exposes advertised reasoning and mode selectors and refreshes them from updates", () => {
    const configOptions = [
      { id: "reasoning", name: "Reasoning", category: "reasoning", type: "select", currentValue: "medium", options: [{ value: "medium", name: "Medium" }, { value: "high", name: "High" }] },
      { id: "mode", name: "Mode", category: "mode", type: "select", currentValue: "safe", options: [{ value: "safe", name: "Safe" }] },
    ];
    expect(acpConfigs({ configOptions })).toEqual([
      { id: "reasoning", name: "Reasoning", category: "reasoning", current: "medium", options: [{ value: "medium", name: "Medium", group: undefined }, { value: "high", name: "High", group: undefined }] },
      { id: "mode", name: "Mode", category: "mode", current: "safe", options: [{ value: "safe", name: "Safe", group: undefined }] },
    ]);
    expect(acpConfigs({ configOptions: [{ id: "model", type: "select", currentValue: "m", options: [{ value: "m", name: "Model" }] }] })).toEqual([]);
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

describe("ACP slash commands and plans", () => {
  it("bounds valid command hints and replaces the work plan on updates", () => {
    expect(acpCommands({ availableCommands: [{ name: "review", description: "Review changes", input: { hint: "Add a focus area" } }, { name: "plugin:review" }, { name: "bad command" }, null] })).toEqual([{ name: "review", description: "Review changes", hint: "Add a focus area" }, { name: "plugin:review", description: "" }]);
    const state = applyAcpEvents(emptyAcpView(), [
      update({ sessionUpdate: "available_commands_update", availableCommands: [{ name: "review", description: "Review changes" }] }),
      update({ sessionUpdate: "plan", entries: [{ content: "Inspect the project", status: "in_progress" }, { content: "Apply approved edits", status: "pending" }] }),
    ]);
    expect(state.commands).toEqual([{ name: "review", description: "Review changes" }]);
    expect(state.plan).toEqual(["Inspect the project", "Apply approved edits"]);
    expect(applyAcpEvents(state, [update({ sessionUpdate: "plan", entries: [] })]).plan).toEqual([]);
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

describe("ACP agent metadata and preferences", () => {
  it("recognizes codex, claude, antigravity, and opencode as valid ACP agents", () => {
    expect(ACP_AGENTS).toEqual(["codex", "claude", "antigravity", "opencode"]);
    for (const agent of ACP_AGENTS) {
      expect(isAcpAgent(agent)).toBe(true);
      expect(isPartnerBackend(agent)).toBe(true);
    }
    expect(isPartnerBackend("builtin")).toBe(true);
    expect(isAcpAgent("builtin")).toBe(false);
    expect(isAcpAgent("unknown")).toBe(false);
    expect(isPartnerBackend("unknown")).toBe(false);
  });

  it("provides correct human-readable display labels for all agents", () => {
    expect(acpAgentLabel("codex")).toBe("Codex");
    expect(acpAgentLabel("claude")).toBe("Claude Agent");
    expect(acpAgentLabel("antigravity")).toBe("Antigravity");
    expect(acpAgentLabel("opencode")).toBe("OpenCode");
  });

  it("reads and writes partner backend preferences including antigravity and opencode", () => {
    for (const backend of ["builtin", "codex", "claude", "antigravity", "opencode"] as const) {
      writePartnerBackendPreference(backend);
      expect(readPartnerBackendPreference()).toBe(backend);
    }
    window.localStorage.setItem("floatdaw.partnerBackend", "invalid-backend");
    expect(readPartnerBackendPreference()).toBe("builtin");
  });
});


it("preserves bounded measurement provenance without private nested payloads", () => {
  const state = applyAcpEvents(emptyAcpView(), [{ type: "float_tool", id: "scope", method: "analyze_audio", status: "completed", input: {}, outcome: {
    observed_revision: 19, measurement_revision: 17, range: { start_sample: 48000, end_sample: 144000, path: "SECRET" },
    project_end_sample: 240000, full_project_analysis: false, fidelity: { status: "degraded", warnings: ["SECRET"] },
    clipping_interval_count: 2, truncated: true, path: "SECRET", audio: [1,2]
  } }]);
  expect(state.entries[0].facts?.outcome).toMatchObject({ measurement_revision: 17, observed_revision: 19,
    range_start_sample: 48000, range_end_sample: 144000, project_end_sample: 240000,
    full_project_analysis: false, fidelity_status: "degraded", clipping_interval_count: 2 });
  expect(JSON.stringify(state)).not.toContain("SECRET");
});

it.each(["project_mix", "isolated_track", "isolated_clip"])("preserves measurement signal scope %s", scope => {
 const state = applyAcpEvents(emptyAcpView(), [{type:"float_tool",id:"scope",method:"analyze_audio",status:"completed",outcome:{render_scope:scope}}]);
 expect(state.entries[0].facts?.outcome.render_scope).toBe(scope);
 const unsafe = applyAcpEvents(emptyAcpView(), [{type:"float_tool",id:"unsafe",method:"analyze_audio",status:"completed",outcome:{render_scope:"/private/SECRET"}}]);
 expect(JSON.stringify(unsafe)).not.toContain("SECRET");
});

it.each(["start_analysis_job", "get_analysis_job_status"])("preserves closed recovery provenance for %s", method => {
  const reduce = (outcome: Record<string, unknown>) => applyAcpEvents(emptyAcpView(), [
    { type: "float_tool", id: "analysis", method, status: "completed", outcome },
  ]).entries[0].facts?.outcome;
  expect(reduce({ recovered: true, result_source: "persisted_record", result_verification: "not_reverified",
    measurement_revision: 17, observed_revision: 19, job_id: "PRIVATE", path: "/PRIVATE", extra: "PRIVATE" })).toEqual({
    recovered: true, result_source: "persisted_record", result_verification: "not_reverified",
    measurement_revision: 17, observed_revision: 19,
  });
  expect(reduce({ recovered: false, result_source: "worker_output" })).toEqual({ recovered: false, result_source: "worker_output" });
  for (const value of ["/private/SECRET", "unknown", "true", 1, null, { private: "SECRET" }, ["SECRET"]]) {
    expect(reduce({ recovered: value, result_source: value, result_verification: value })).toEqual({});
  }
});


it.each(["pending", "running", "completed", "failed", "interrupted"])("preserves closed analysis lifecycle %s independently of call completion", status => {
  for (const method of ["start_analysis_job", "get_analysis_job_status"]) {
    const state = applyAcpEvents(emptyAcpView(), [{ type: "float_tool", id: "job", method, status: "completed", outcome: { status } }]);
    expect(state.entries[0].status).toBe("completed");
    expect(state.entries[0].facts?.outcome.status).toBe(status);
  }
});
it.each([undefined, null, 1, true, {}, [], "unknown", "/private/SECRET"])("drops malformed analysis lifecycle %j", status => {
  const state = applyAcpEvents(emptyAcpView(), [{ type: "float_tool", id: "job", method: "get_analysis_job_status", status: "completed", outcome: { status } }]);
  expect(state.entries[0].facts?.outcome).toEqual({});
});
it("keeps every provider model and only falls back to modes without a mode select", () => {
  const options = Array.from({length:265}, (_,i)=>({value:`provider/${i}`,name:`Model ${i}`}));
  expect(acpModel({configOptions:[{id:"model",type:"select",currentValue:"provider/264",options}]})?.options).toHaveLength(265);
  const modes={currentModeId:"default",availableModes:[{id:"default",name:"Default"},{id:"yolo",name:"YOLO"}]};
  expect(acpConfigs({modes})[0]?.options[1].value).toBe("yolo");
  expect(acpConfigs({modes,configOptions:[{id:"mode",category:"mode",type:"select",currentValue:"yolo",options:[{value:"yolo",name:"YOLO"}]}]}).map(x=>x.id)).toEqual(["mode"]);
});
it("restores only explicitly selected values after refreshing model-dependent choices", async () => {
  const {remember, restoreChoices} = await import("./acpPreferences");
  localStorage.clear();
  remember("codex", "model", "b"); remember("codex", "config:thought_level:effort", "ultra");
  const model = {id:"model",type:"select",currentValue:"a",options:[{name:"A",value:"a"},{name:"B",value:"b"}]};
  const sent:object[]=[];
  const request = async (payload:object) => {
    sent.push(payload);
    return {configOptions:[{...model,currentValue:"b"},{id:"effort",type:"select",category:"thought_level",currentValue:sent.length===1?"low":"ultra",options:[{name:"Low",value:"low"},{name:"Ultra",value:"ultra"}]}]};
  };
  for (const agent of ["claude","codex"] as const) await restoreChoices(agent,"c",{configOptions:[model]},request,()=>{throw Error()});
  expect(sent).toEqual([{action:"set_model",connection:"c",config_id:"model",value:"b"},{action:"set_config",connection:"c",config_id:"effort",value:"ultra"}]);
});
it("reads agy diff and command fields, retaining opaque option IDs",()=>{
  const events=[{kind:"edit",content:[{type:"diff",path:"hello.txt",newText:"hello"}],rawInput:{TargetFile:"hello.txt"}},
    {kind:"execute",rawInput:{CommandLine:"ls -la",Cwd:"workspace"}}].map((tool,i)=>({type:"permission",request_id:String(i),tool,options:[{optionId:`allow-${i}`,kind:"allow_once",name:"Allow"}]}));
  const [edit,execute]=applyAcpEvents(emptyAcpView(),events).permissions;
  expect(edit.diffs).toEqual([{path:"hello.txt",before:"",after:"hello"}]);
  expect(execute).toMatchObject({command:"ls -la",locations:["workspace"],options:[{id:"allow-1",kind:"allow_once"}]});
});
it("keeps unrecognized permission input fields inspectable",()=>{
  const event={type:"permission",request_id:"r",tool:{kind:"edit",title:"Edit",rawInput:{file_path:"song.txt",old_string:"old",new_string:"new",command:"",options:{replace_all:true}}},
    options:[{optionId:"ok",kind:"allow_once",name:"Allow"}]};
  const [permission]=applyAcpEvents(emptyAcpView(),[event]).permissions;
  expect(permission.extra).toEqual([{key:"file_path",value:"song.txt"},{key:"old_string",value:"old"},{key:"new_string",value:"new"},{key:"options",value:'{"replace_all":true}'}]);
  const [shown]=applyAcpEvents(emptyAcpView(),[{...event,tool:{rawInput:{command:"ls",cwd:"w"}}}]).permissions;
  expect(shown.extra).toEqual([]);
});
