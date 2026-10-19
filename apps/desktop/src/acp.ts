/** Only validated display fields from untrusted ACP updates reach the conversation UI. */
export type AcpAgent = "codex" | "claude";
export type PartnerBackend = "builtin" | AcpAgent;
export interface AcpSession { connection: string; initialize: { authMethods?: { id: string; name: string; type?: string }[] }; session: unknown; session_error: string | null }
export interface AcpPermission { id: string; title: string; detail: string; options: { id: string; name: string }[] }
export interface AcpModel { id: string; current: string; options: { value: string; name: string; group?: string }[] }
export interface AcpEntry { id: string; kind: "user" | "text" | "tool"; text: string; title?: string; status?: string }
/** Config choices are data, never a hard-coded model catalog or permission controls. */
export function acpModel(value: unknown): AcpModel | null {
  const config = object(value);
  if (!Array.isArray(config.configOptions)) return null;
  for (const raw of config.configOptions.slice(0, 100)) {
    const option = object(raw);
    if (option.type !== "select" || !(option.category === "model" || (!option.category && option.id === "model"))) continue;
    const options = Array.isArray(option.options) ? option.options.slice(0, 200).flatMap(raw => {
      const item = object(raw);
      const values = Array.isArray(item.options) && typeof item.group === "string" ? item.options.slice(0, 200) : [item];
      return values.flatMap(raw => {
        const value = object(raw); const id = text(value.value); const name = text(value.name);
        return id && name ? [{ value: id, name, group: text(item.group) ? text(item.name) : undefined }] : [];
      });
    }) : [];
    const id = text(option.id); const current = text(option.currentValue);
    if (id && options.length && options.some(option => option.value === current)) return { id, current, options };
  }
  return null;
}
export interface AcpView { entries: AcpEntry[]; permissions: AcpPermission[]; connected: boolean; sequence: number; loginRunning: boolean; loginOutput: string; overflow: boolean; authLabel: string; authKind: string; model: AcpModel | null }
export const emptyAcpView = (): AcpView => ({ entries: [], permissions: [], connected: true, sequence: 0, loginRunning: false, loginOutput: "", overflow: false, authLabel: "", authKind: "", model: null });
function isObject(value: unknown): value is Record<string, unknown> { return value !== null && typeof value === "object" && !Array.isArray(value); }
function object(value: unknown): Record<string, unknown> { return isObject(value) ? value : {}; }
function text(value: unknown): string { return typeof value === "string" ? value : ""; }
export function applyAcpEvents(current: AcpView, events: unknown[]): AcpView {
  const state = { ...current, entries: [...current.entries], permissions: [...current.permissions] };
  for (const raw of events) {
    const event = object(raw);
    if (event.type === "auth_status") { state.authLabel = text(event.label); state.authKind = text(event.kind); }
    if (event.type === "login_started") { state.loginRunning = true; state.loginOutput = ""; }
    if (event.type === "login_finished") { state.loginRunning = false; state.loginOutput = ""; }
    if (event.type === "login_output") state.loginOutput = (state.loginOutput + text(event.text)).slice(-64000).replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "");
    if (event.type === "disconnected") { state.connected = false; state.permissions = []; state.loginRunning = false; state.loginOutput = ""; }
    if (event.type === "turn_end") state.permissions = [];
    if (event.type === "permission") {
      const id = text(event.request_id);
      const options = Array.isArray(event.options) ? event.options.flatMap(raw => {
        const option = object(raw); const id = text(option.optionId); const name = text(option.name);
        return id && name ? [{ id, name }] : [];
      }) : [];
      if (id && options.length && !state.permissions.some(p => p.id === id)) {
        const tool = object(event.tool);
        const detail = JSON.stringify({ input: tool.rawInput, locations: tool.locations }, null, 2);
        state.permissions.push({ id, title: text(tool.title), detail, options });
      }
    }
    if (event.type !== "update") continue;
    const update = object(event.update);
    if (update.sessionUpdate === "config_option_update") state.model = acpModel(update);
    if (update.sessionUpdate === "agent_message_chunk") {
      const content = object(update.content);
      if (content.type !== "text") continue;
      const chunk = text(content.text); const last = state.entries.at(-1);
      if (last?.kind === "text") state.entries[state.entries.length - 1] = { ...last, text: last.text + chunk };
      else state.entries.push({ id: `acp-${state.sequence++}`, kind: "text", text: chunk });
    }
    if (update.sessionUpdate === "tool_call" || update.sessionUpdate === "tool_call_update") {
      const id = text(update.toolCallId); if (!id) continue;
      const index = state.entries.findIndex(entry => entry.id === `tool-${id}`);
      const title = text(update.title); const status = text(update.status);
      const old = state.entries[index];
      const entry: AcpEntry = { id: `tool-${id}`, kind: "tool", title: title || old?.title || text(update.name), status: status || old?.status, text: `${title || old?.text.split(" · ")[0] || text(update.name)}${status ? ` · ${status}` : ""}` };
      if (index >= 0) state.entries[index] = entry; else state.entries.push(entry);
    }
  }
  if (state.entries.length > 4096 || state.entries.reduce((n, e) => n + e.text.length, 0) > 2_000_000) return { ...current, connected: false, permissions: [], overflow: true };
  return state;
}
