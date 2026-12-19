/** Only validated display fields from untrusted ACP updates reach the conversation UI. */
export type AcpAgent = "codex" | "claude" | "antigravity" | "opencode";
export type PartnerBackend = "builtin" | AcpAgent;
export const ACP_AGENTS: readonly AcpAgent[] = ["codex", "claude", "antigravity", "opencode"];

export function acpAgentLabel(agent: AcpAgent): string {
  switch (agent) {
    case "codex": return "Codex";
    case "claude": return "Claude Agent";
    case "antigravity": return "Antigravity";
    case "opencode": return "OpenCode";
  }
}

export function isAcpAgent(value: unknown): value is AcpAgent {
  return typeof value === "string" && (ACP_AGENTS as readonly string[]).includes(value);
}

export function isPartnerBackend(value: unknown): value is PartnerBackend {
  return value === "builtin" || isAcpAgent(value);
}

const PARTNER_BACKEND_PREFERENCE_KEY = "floatdaw.partnerBackend";
const partnerBackendListeners = new Set<(backend: PartnerBackend) => void>();

/** Reads the preferred Partner backend, falling back to the built-in assistant. */
export function readPartnerBackendPreference(): PartnerBackend {
  try {
    const value = window.localStorage.getItem(PARTNER_BACKEND_PREFERENCE_KEY);
    return isPartnerBackend(value) ? value : "builtin";
  } catch {
    return "builtin";
  }
}

/** Saves the preferred backend and notifies settings surfaces in this window. */
export function writePartnerBackendPreference(backend: PartnerBackend): void {
  try {
    window.localStorage.setItem(PARTNER_BACKEND_PREFERENCE_KEY, backend);
  } catch {
    // The active surface still receives the choice if storage is unavailable.
  }
  for (const listener of partnerBackendListeners) listener(backend);
}

/** Subscribes to backend preference changes from another settings surface or tab. */
export function subscribePartnerBackendPreference(listener: (backend: PartnerBackend) => void): () => void {
  partnerBackendListeners.add(listener);
  const onStorage = (event: StorageEvent) => {
    if (event.key === PARTNER_BACKEND_PREFERENCE_KEY) listener(readPartnerBackendPreference());
  };
  window.addEventListener("storage", onStorage);
  return () => {
    partnerBackendListeners.delete(listener);
    window.removeEventListener("storage", onStorage);
  };
}
export interface AcpSessionInfo { sessionId: string; title?: string; updatedAt?: string }
export interface AcpSession { connection: string; session_id?: string; initialize: { authMethods?: { id: string; name: string; type?: string }[]; agentCapabilities?: { loadSession?: boolean; sessionCapabilities?: { list?: object | null; resume?: object | null } } }; session: unknown; session_error: string | null }
export interface AcpPermission { id: string; title: string; kind: string; command: string; locations: string[]; description: string; diffs: {path:string;before:string;after:string}[]; extra: {key:string;value:string}[]; options: { id: string; name: string; kind?: string }[] }
export interface AcpModel { id: string; current: string; options: { value: string; name: string; description?: string; group?: string }[] }
export interface AcpConfig { legacyMode?: boolean; id: string; name: string; category: string; current: string; options: { value: string; name: string; description?: string; group?: string }[] }
/** Live model and option controls exposed by the connected ACP panel to Settings. */
export interface AcpSettingsController {
  agent: AcpAgent;
  model: AcpModel | null;
  configs: AcpConfig[];
  disabled: boolean;
  setModel(value: string): void;
  setConfig(id: string, value: string): void;
}
export interface AcpCommand { name: string; description: string; hint?: string }
export interface AcpToolFacts { method: string; input: Record<string, string | number>; outcome: Record<string, string | number | boolean> }
export interface AcpEntry { started?:number; ended?:number; stream?:string; id: string; kind: "user" | "text" | "tool" | "receipt"; text: string; title?: string; status?: string; facts?: AcpToolFacts }
export interface AcpMedia { type: "image" | "audio"; mimeType: string; data: string }
export interface AcpMessageEntry extends AcpEntry { kind: "user" | "text"; media?: AcpMedia[]; unsupported?: boolean }
export interface AcpSettled { settled: boolean; failed: boolean; pendingImports: number; exportPending: boolean; revision?: number }
/** Config choices are data, never a hard-coded model catalog or permission controls. */
export function acpModel(value: unknown): AcpModel | null {
  const config = object(value);
  if (!Array.isArray(config.configOptions)) return null;
  for (const raw of config.configOptions.slice(0, 100)) {
    const option = object(raw);
    if (option.type !== "select" || !(option.category === "model" || (!option.category && option.id === "model"))) continue;
    const options = Array.isArray(option.options) ? option.options.flatMap(raw => {
      const item = object(raw);
      const values = Array.isArray(item.options) && typeof item.group === "string" ? item.options : [item];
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
export function acpConfigs(value: unknown): AcpConfig[] {
  const config = object(value);
  const configs: AcpConfig[] = (Array.isArray(config.configOptions) ? config.configOptions : []).slice(0, 100).flatMap(raw => {
    const option = object(raw);
    if (option.type !== "select" || option.category === "model" || (!option.category && option.id === "model") || !Array.isArray(option.options)) return [];
    const choices = option.options.flatMap(rawChoice => {
      const choice = object(rawChoice);
      const values = Array.isArray(choice.options) && typeof choice.group === "string" ? choice.options : [choice];
      return values.flatMap(rawValue => {
        const value = object(rawValue); const id = text(value.value); const name = text(value.name);
        return id && name ? [{ value: id, name, description: text(value.description) || undefined, group: text(choice.group) ? text(choice.name) : undefined }] : [];
      });
    });
    const id = text(option.id); const current = text(option.currentValue);
    return id && choices.length && choices.some(choice => choice.value === current)
      ? [{ id, name: text(option.name) || id, category: text(option.category) || "", current, options: choices }] : [];
  });
  const modes = object(config.modes);
  if (!configs.some(item => item.category === "mode") && Array.isArray(modes.availableModes)) {
    const current = text(modes.currentModeId);
    const options = modes.availableModes.flatMap(raw => {
      const mode = object(raw); const value = text(mode.id);
      return value ? [{ value, name: text(mode.name) || value, description: text(mode.description) }] : [];
    });
    if (options.some(item => item.value === current)) configs.push({ id: "@mode", name: "Mode", category: "mode", current, options, legacyMode: true });
  }
  return configs;
}
export function acpCommands(value: unknown): AcpCommand[] {
  const update = object(value);
  if (!Array.isArray(update.availableCommands)) return [];
  return update.availableCommands.slice(0, 100).flatMap(raw => {
    const command = object(raw); const name = text(command.name);
    const input = object(command.input);
    const hint = text(input.hint).slice(0, 240);
    return name && /^[\w.:-]{1,64}$/.test(name) ? [{ name, description: text(command.description).slice(0, 240), ...(hint ? { hint } : {}) }] : [];
  });
}
export interface AcpView { entries: AcpEntry[]; permissions: AcpPermission[]; connected: boolean; sequence: number; loginRunning: boolean; loginOutput: string; overflow: boolean; authLabel: string; authKind: string; model: AcpModel | null; configs: AcpConfig[]; commands: AcpCommand[]; plan: string[]; ignoredToolIds: string[]; settled: AcpSettled | null }
export const emptyAcpView = (): AcpView => ({ entries: [], permissions: [], connected: true, sequence: 0, loginRunning: false, loginOutput: "", overflow: false, authLabel: "", authKind: "", model: null, configs: [], commands: [], plan: [], ignoredToolIds: [], settled: null });
function isObject(value: unknown): value is Record<string, unknown> { return value !== null && typeof value === "object" && !Array.isArray(value); }
function object(value: unknown): Record<string, unknown> { return isObject(value) ? value : {}; }
function text(value: unknown): string { return typeof value === "string" ? value : ""; }
// rawInput fields the card already shows; anything else stays inspectable so a request is never shown as detail-free.
const PERMISSION_SHOWN_INPUT = new Set(["command", "CommandLine", "cwd", "workdir", "Cwd", "TargetFile", "path", "description", "Description"]);
function permissionExtra(input: Record<string, unknown>): { key: string; value: string }[] {
  return Object.entries(input).flatMap(([key, value]) => {
    if (PERMISSION_SHOWN_INPUT.has(key) && typeof value === "string" || value === undefined || value === null || value === "") return [];
    const shown = typeof value === "string" ? value : JSON.stringify(value) ?? "";
    return shown ? [{ key: key.slice(0, 80), value: shown.slice(0, 4000) }] : [];
  }).slice(0, 24);
}
function acpMedia(value: unknown): AcpMedia | null {
  const content = object(value); const type = content.type; const mimeType = text(content.mimeType); const data = text(content.data);
  if (!((type === "image" && ["image/png", "image/jpeg", "image/webp", "image/gif"].includes(mimeType))
    || (type === "audio" && ["audio/wav", "audio/x-wav", "audio/mpeg", "audio/mp4", "audio/ogg", "audio/webm", "audio/flac"].includes(mimeType)))
    || data.length === 0 || data.length > 1_000_000 || !/^[A-Za-z0-9+/]*={0,2}$/.test(data)) return null;
  return { type, mimeType, data };
}
function appendMessageChunk(state: AcpView, update: Record<string, unknown>, kind: "user" | "text"): void {
  const content = object(update.content); const messageId = text(update.messageId).slice(0, 256);
  const lastIndex = state.entries.length - 1;
  const index = messageId ? state.entries.findIndex(entry => entry.id === `acp-${kind}-${messageId}` && entry.kind === kind)
    : state.entries[lastIndex]?.kind === kind ? lastIndex : -1;
  const id = messageId ? `acp-${kind}-${messageId}` : index >= 0 ? state.entries[index].id : `acp-${kind}-${state.sequence}`;
  const current = index >= 0 ? state.entries[index] as AcpMessageEntry : null;
  // React may replay state updaters. Earlier renders and saved sessions share
  // these entries, so replace the message instead of appending into that object.
  const message: AcpMessageEntry = current ? { ...current } : { id, kind, text: "", media: [] };
  if (content.type === "text") message.text += text(content.text).slice(0, 64_000 - message.text.length);
  else {
    const media = acpMedia(content);
    if (media) message.media = [...(message.media ?? []), media].slice(0, 8);
    else message.unsupported = true;
  }
  if (index >= 0) state.entries[index] = message;
  else { state.entries.push(message); if (!messageId) state.sequence++; }
}
export function applyAcpEvents(current: AcpView, events: unknown[]): AcpView {
  const state = { ...current, entries: [...current.entries], permissions: [...current.permissions], ignoredToolIds: [...current.ignoredToolIds] };
  for (const raw of events) {
    const event = object(raw);
    if (event.type === "auth_status") { state.authLabel = text(event.label); state.authKind = text(event.kind); }
    if (event.type === "login_started") { state.loginRunning = true; state.loginOutput = ""; }
    if (event.type === "login_finished") { state.loginRunning = false; state.loginOutput = ""; }
    if (event.type === "login_output") state.loginOutput = (state.loginOutput + text(event.text)).slice(-64000).replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "");
    if (event.type === "disconnected") { state.connected = false; state.permissions = []; state.loginRunning = false; state.loginOutput = ""; }
    if (event.type === "turn_end") state.permissions = [];
    if (event.type === "settled") {
      const result = object(event.result);
      state.settled = {
        settled: result.settled === true,
        failed: result.failed === true,
        pendingImports: typeof result.pending_imports === "number" && Number.isFinite(result.pending_imports) ? Math.max(0, Math.floor(result.pending_imports)) : 0,
        exportPending: result.export_pending === true,
        ...(typeof result.revision === "number" && Number.isFinite(result.revision) ? { revision: result.revision } : {}),
      };
    }
    if (event.type === "permission") {
      const id = text(event.request_id);
      const options = Array.isArray(event.options) ? event.options.flatMap(raw => {
        const option = object(raw); const id = text(option.optionId); const name = text(option.name);
        return id && name ? [{ id, name, kind:text(option.kind) || undefined }] : [];
      }) : [];
      if (id && options.length && !state.permissions.some(p => p.id === id)) {
        const tool = object(event.tool);
        const input = object(tool.rawInput);
        const content = Array.isArray(tool.content) ? tool.content.map(object) : [];
        const locations = Array.isArray(tool.locations) ? tool.locations.map(item => text(object(item).path)) : [];
        locations.push(text(input.cwd),text(input.workdir),text(input.Cwd),text(input.TargetFile),text(input.path));
        const diffs = content.filter(c => c.type === "diff").map(c => ({path:text(c.path),before:text(c.oldText),after:text(c.newText)}));
        const description = [text(input.description),text(input.Description),...content.map(c => text(c.text) || text(object(c.content).text))];
        state.permissions.push({ id, title:text(tool.title),kind:text(tool.kind),command:text(input.command) || text(input.CommandLine),
          locations:[...new Set(locations.filter(path=>path && !diffs.some(d=>d.path===path)))],
          description:[...new Set(description.filter(Boolean))].join("\n"),diffs,extra:permissionExtra(input),options });
      }
    }
    if (event.type === "float_tool") {
      const id = text(event.id); const method = text(event.method); if (!id || !method || id.length > 256 || method.length > 128) continue;
      const input: AcpToolFacts["input"] = {};
      const outcome: AcpToolFacts["outcome"] = {};
      const fields = object(event.input);
      for (const key of ["name", "track", "instrument", "bars", "kind", "skill_id", "method", "label", "gain_db", "pan", "command_count"]) {
        const value = fields[key];
        if (typeof value === "string") input[key] = value.slice(0, 160);
        else if (typeof value === "number" && Number.isFinite(value)) input[key] = value;
      }
      for (const [key, value] of Object.entries(object(event.outcome))) {
        if (!["frames", "sample_rate", "true_peak_dbtp", "integrated_lufs", "truncated", "measurement_revision", "project_end_sample", "full_project_analysis", "clipping_interval_count", "output_revision", "observed_revision", "track_count", "note_count", "revision", "base_revision", "source_revision", "history_entry_id", "change_count", "summary", "outcome", "error_code", "error_message", "commit_applied", "before_revision", "after_revision"].includes(key)) continue;
        if (typeof value === "string") outcome[key] = value.slice(0, 300);
        else if (typeof value === "boolean" || (typeof value === "number" && Number.isFinite(value))) outcome[key] = value;
      }
      const observed = object(event.outcome);
      if ((method === "start_analysis_job" || method === "get_analysis_job_status")
        && (observed.status === "pending" || observed.status === "running" || observed.status === "completed"
          || observed.status === "failed" || observed.status === "interrupted")) outcome.status = observed.status;
      if (typeof observed.recovered === "boolean") outcome.recovered = observed.recovered;
      if (observed.result_source === "persisted_record" || observed.result_source === "worker_output") outcome.result_source = observed.result_source;
      if (observed.result_verification === "not_reverified") outcome.result_verification = observed.result_verification;
      const scope = observed.render_scope;
      if (scope === "project_mix" || scope === "isolated_track" || scope === "isolated_clip") outcome.render_scope = scope;
      const range = object(observed.range);
      for (const key of ["start_sample", "end_sample"]) {
        const value = range[key];
        if (typeof value === "number" && Number.isSafeInteger(value) && value >= 0) outcome[`range_${key}`] = value;
      }
      const fidelity = object(observed.fidelity).status;
      if (fidelity === "full" || fidelity === "degraded" || fidelity === "failed") outcome.fidelity_status = fidelity;
      const entry: AcpEntry = { id: `float-${id}`, kind: "tool", text: method, title: method, status: text(event.status), facts: { method, input, outcome } };
      const index = state.entries.findIndex(e => e.id === entry.id);
      entry.started = state.entries[index]?.started ?? Date.now();
      if (["completed","succeeded","failed"].includes(entry.status ?? "")) entry.ended = state.entries[index]?.ended ?? Date.now();
      if (index >= 0) state.entries[index] = entry; else state.entries.push(entry);
    }
    if (event.type !== "update") continue;
    const update = object(event.update);
    if (update.sessionUpdate === "config_option_update") { state.model = acpModel(update); state.configs = mergeModes(state.configs, acpConfigs(update)); }
    if (update.sessionUpdate === "current_mode_update") state.configs = state.configs.map(item => item.legacyMode && item.options.some(o => o.value === update.currentModeId) ? {...item,current:text(update.currentModeId)} : item);
    if (update.sessionUpdate === "available_commands_update") state.commands = acpCommands(update);
    if (update.sessionUpdate === "plan") {
      state.plan = Array.isArray(update.entries) ? update.entries.slice(0, 64).flatMap(raw => {
        const entry = object(raw); const content = text(entry.content);
        return content ? [content.slice(0, 300)] : [];
      }) : [];
    }
    if (update.sessionUpdate === "agent_message_chunk") appendMessageChunk(state, update, "text");
    if (update.sessionUpdate === "user_message_chunk") appendMessageChunk(state, update, "user");
    if (update.sessionUpdate === "tool_call" || update.sessionUpdate === "tool_call_update") {
      const id = text(update.toolCallId); if (!id || id.length > 256) continue;
      const input = object(update.rawInput);
      const titleText = text(update.title) || text(update.name);
      if (state.ignoredToolIds.includes(id)) continue;
      if (input.server === "float-daw" || /(?:mcp[._]|mcp__)float[-_]daw[._-]/.test(titleText) || titleText.startsWith("float-daw") || id.startsWith("guardian_assessment:")) {
        state.ignoredToolIds = [...state.ignoredToolIds.slice(-4095), id];
        continue;
      }
      const index = state.entries.findIndex(entry => entry.id === `tool-${id}`);
      const title = text(update.title); const status = text(update.status);
      const old = state.entries[index];
      const output = Array.isArray(update.content) ? update.content.map(item => text(object(object(item).content).text)).join("\n") : "";
      const stream = (output || old?.stream || "").slice(-1500);
      const entry: AcpEntry = { stream, id: `tool-${id}`, kind: "tool", title: title || old?.title || text(update.name), status: status || old?.status, text: `${title || old?.text.split(" · ")[0] || text(update.name)}${status ? ` · ${status}` : ""}` };
      entry.started = state.entries[index]?.started ?? Date.now();
      if (["completed","succeeded","failed"].includes(entry.status ?? "")) entry.ended = state.entries[index]?.ended ?? Date.now();
      if (index >= 0) state.entries[index] = entry; else state.entries.push(entry);
    }
  }
  if (state.entries.length > 4096 || state.entries.reduce((n, e) => n + e.text.length + (e.stream?.length ?? 0) + JSON.stringify(e.facts ?? {}).length + ((e as AcpMessageEntry).media?.reduce((size, media) => size + media.data.length, 0) ?? 0), 0) > 2_000_000) return { ...current, connected: false, permissions: [], overflow: true };
  return state;
}
export function mergeModes(previous: AcpConfig[], next: AcpConfig[]) {
  return next.some(item => item.category === "mode") ? next : [...next, ...previous.filter(item => item.legacyMode)];
}
