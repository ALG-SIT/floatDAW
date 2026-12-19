import { AcpPermissionCard } from "./AcpPermissionCard";
import { PartnerChoices } from "./PartnerChoices";
import { choices, configRequest, connectOptions, remember, restoreChoices, settingKey } from "../acpPreferences";
import { builtinInstrumentTitleKey } from "../builtinInstruments";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { acpAgentLabel, acpConfigs, acpModel, applyAcpEvents, emptyAcpView, type AcpAgent, type AcpEntry, type AcpMessageEntry, type AcpSession, type AcpSessionInfo, type AcpSettingsController } from "../acp";
import { MarkdownMessage } from "./MarkdownMessage";
import { Icon } from "./Icon";
import PartnerActivityTimeline from "./PartnerActivityTimeline";
import { PartnerComposer } from "./PartnerComposer";
import { PartnerMessageFrame } from "./PartnerMessageFrame";
import { PartnerResponse } from "./PartnerResponse";
import type { ActivityEntry, PartnerActivity } from "../partnerActivity";
import type { KeyboardEvent, ReactNode } from "react";
import type { MessageKey } from "../locales/en";
import "../acp.css";
const request = <T,>(value: object): Promise<T> => invoke<T>("acp_request", { request: value });
type AcpSetupStatus = { phase: "idle" | "downloading" | "extracting"; downloaded: number; total: number };
const megabytes = (bytes: number) => Math.round(bytes / (1024 * 1024));
// Past-session switching is hidden for now; the code stays so it can be switched back on.
const SHOW_SESSION_PICKER = false;
const SETTING_DEBOUNCE_MS = 250;
const MODEL_KEY = "@model";
type PendingSetting = { value?: string; accepted: string; inflight: boolean; timer?: ReturnType<typeof setTimeout> };
const advertised = (value: unknown): boolean => value !== null && typeof value === "object" && !Array.isArray(value);

const activityMethods: Record<string, string> = {
  get_project_overview: "project_summary", get_track_detail: "inspect_track",
  get_command_schema: "find_tools", get_agent_tool_schema: "find_tools", get_capabilities: "find_tools", get_parameter_metadata: "find_tools",
  get_history: "read_observation", get_factory_instrument_catalog: "list_sounds",
  load_factory_instrument: "set_instrument", load_factory_drum_kit: "set_instrument",
  execute_commands: "edit_commands", propose_commands: "edit_commands", render_preview: "measure_mix", compare_preview: "measure_mix", analyze_project: "measure_mix", analyze_audio: "measure_mix", read_production_skill: "read_skill",
  start_analysis_job: "measure_mix", get_analysis_job_status: "measure_mix",
};
function acpTimeline(entries: AcpEntry[], t: (key: MessageKey, params?: Record<string, string | number>) => string): PartnerActivity {
  const timeline: ActivityEntry[] = entries.filter(entry => entry.kind === "tool").map((entry, index) => {
    let status: "ok" | "failed" | "running" = entry.status === "completed" || entry.status === "succeeded" ? "ok" : entry.status === "failed" ? "failed" : "running";
    const method = entry.facts?.method ?? (entry.title ?? "").split(/[./:]/).at(-1) ?? "";
    const input = entry.facts?.input ?? {}; const outcome = entry.facts?.outcome ?? {};
    const analysisJob = method === "start_analysis_job" || method === "get_analysis_job_status";
    let jobLabel: string | undefined;
    if (analysisJob) {
      // Tool-call completion only acknowledges the request. The job has its own lifecycle.
      const lifecycle = outcome.status;
      if (status === "failed" || lifecycle === "failed" || lifecycle === "interrupted") {
        status = "failed";
        jobLabel = t(lifecycle === "interrupted" ? "acp.analysisInterrupted" : "partner.activityFailedMeasureMix");
      } else if (status === "ok" && lifecycle === "completed" && method === "start_analysis_job") {
        // AnalysisJobStarted has no result, even if completion races with this response.
        jobLabel = t("acp.analysisAccepted");
      } else if (status === "ok" && lifecycle === "completed" && typeof outcome.measurement_revision === "number") {
        // The dispatcher emits measurement_revision only from a returned result.
        jobLabel = undefined;
      } else {
        status = "running";
        jobLabel = t(lifecycle === "running" ? "partner.activityMeasureMix" : "acp.analysisChecking");
      }
    }
    const target = input.track ?? input.name;
    const instrumentTitle = typeof input.instrument === "string" ? builtinInstrumentTitleKey(input.instrument) : undefined;
    const instrument = instrumentTitle ? t(instrumentTitle) : input.instrument;
    // Only what the user can read at a glance. Revisions, sample counts and error codes stay out of the panel.
    const detail = [instrument, input.bars ? t("acp.activityBars", { bars: String(input.bars) }) : "", typeof input.gain_db === "number" ? `${input.gain_db} dB` : "", input.kind,
      status === "failed" ? outcome.error_message : "",
      outcome.commit_applied === true || outcome.outcome === "committed_save_failed" ? t("acp.activityCommitted") : ""].filter(Boolean).map(String).join(" · ");
    const customLabel = jobLabel ?? (method === "analyze_audio" ? t("acp.activityMeasurement") : method === "execute_commands" && typeof input.label === "string" ? input.label : /[\u3040-\u30ff\u3400-\u9fff]/u.test(method) ? method : undefined);
    return { kind: "step", started:entry.started, ended:entry.ended, stream:entry.stream, id: `acp-${entry.id}`, stepId: entry.id, tool: activityMethods[method] ?? method, status, label: customLabel, target: typeof target === "string" ? target : undefined, detail };
  });
  return { requestId: "acp", entries: timeline, stage: "finished" };
}

export default function ExternalPartnerPanel({ agent, active, onBusy, onSettingsControllerChange, onConnectionChange, newSessionRequest = 0, menuExtra }: { agent: AcpAgent; active: boolean; onBusy: (busy: boolean) => void; onSettingsControllerChange?: (controller: AcpSettingsController | null) => void; onConnectionChange?: (agent: AcpAgent, ready: boolean) => void; newSessionRequest?: number; menuExtra?: ReactNode }) {
  const { t } = useI18n();
  const [session, setSession] = useState<AcpSession | null>(null);
  const [sessionId, setSessionId] = useState("");
  const [sessions, setSessions] = useState<AcpSessionInfo[]>([]);
  const [sessionListSupported, setSessionListSupported] = useState(false);
  const [resumeHistoryUnavailable, setResumeHistoryUnavailable] = useState(false);
  const [view, setView] = useState(emptyAcpView);
  const [busy, setBusy] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [loginInput, setLoginInput] = useState("");
  const [commandsDismissed, setCommandsDismissed] = useState(false);
  const [switchingSession, setSwitchingSession] = useState(false);
  const [error, setError] = useState("");
  const [setup, setSetup] = useState<AcpSetupStatus | null>(null);
  const live = useRef(true);
  const connection = useRef<string | null>(null);
  const operation = useRef(false);
  const stopping = useRef(false);
  const messages = useRef<HTMLDivElement | null>(null);
  const composer = useRef<HTMLTextAreaElement | null>(null);
  const sessionHistory = useRef(new Map<string, AcpEntry[]>());
  const pendingSettings = useRef(new Map<string, PendingSetting>());
  const settingsQueue = useRef(Promise.resolve());
  const [commandIndex, setCommandIndex] = useState(0);
  const follow = useRef(true);
  const label = acpAgentLabel(agent);
  const ready = Boolean(session?.session && view.connected && view.authKind !== "none");
  useEffect(() => {
    live.current = true;
    const settings = pendingSettings.current;
    return () => { live.current = false; for (const entry of settings.values()) clearTimeout(entry.timer); settings.clear(); if (connection.current) void request({ action: "disconnect", connection: connection.current }).catch(() => {}); };
  }, []);
  // The first Antigravity connect downloads the server (hundreds of MB) before it starts.
  useEffect(() => {
    if (!busy || session || agent !== "antigravity") { setSetup(null); return; }
    let stopped = false;
    const tick = () => void request<AcpSetupStatus>({ action: "setup_status", agent }).then(status => { if (!stopped) setSetup(status.phase === "idle" ? null : status); }).catch(() => {});
    tick();
    const timer = setInterval(tick, 500);
    return () => { stopped = true; clearInterval(timer); };
  }, [agent, busy, session]);
  useEffect(() => { if (messages.current && follow.current) messages.current.scrollTop = messages.current.scrollHeight; }, [view.entries, view.permissions.length]);
  useEffect(() => {
    if (!session || switchingSession) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const result = await request<{ events: unknown[]; connected: boolean }>({ action: "poll", connection: session.connection });
        if (stopped) return;
        if (result.events.length) {
          setView(previous => applyAcpEvents(previous, result.events));
        }
        if (!result.connected) { setView(previous => ({ ...previous, connected: false, permissions: [], loginRunning: false, loginOutput: "" })); return; }
      } catch (e) { if (!stopped) { setError(String(e)); setView(previous => ({ ...previous, connected: false, permissions: [], loginRunning: false, loginOutput: "" })); } return; }
      if (!stopped) timer = setTimeout(() => void poll(), 250);
    };
    void poll(); return () => { stopped = true; clearTimeout(timer); };
  }, [session, switchingSession]);
  useEffect(() => {
    if (!SHOW_SESSION_PICKER || !session?.session) { setSessions([]); setSessionListSupported(false); return; }
    const capabilities = session.initialize.agentCapabilities;
    const canRestore = capabilities?.loadSession === true || advertised(capabilities?.sessionCapabilities?.resume);
    if (!advertised(capabilities?.sessionCapabilities?.list) || !canRestore) { setSessions([]); setSessionListSupported(false); return; }
    let cancelled = false;
    void request<{ supported: boolean; sessions: AcpSessionInfo[] }>({ action: "list_sessions", connection: session.connection }).then(result => {
      if (!cancelled) { setSessionListSupported(result.supported); setSessions(result.sessions); }
    }).catch(reason => { if (!cancelled) setError(String(reason)); });
    return () => { cancelled = true; };
  }, [session, sessionId]);
  useEffect(() => {
    if (view.overflow && session) void request({ action: "disconnect", connection: session.connection }).catch(() => {});
  }, [view.overflow, session]);
  const run = useCallback(async (work: () => Promise<void>) => {
    if (operation.current) return;
    operation.current = true; stopping.current = false; setBusy(true); onBusy(true); setError("");
    try { await work(); } catch (e) { if (live.current && !stopping.current) setError(String(e)); }
    finally { operation.current = false; if (live.current) setBusy(false); onBusy(false); }
  }, [onBusy]);
  const restore = useCallback(async (connection: string, data: unknown) => {
    const state = await restoreChoices(agent, connection, data, request, reason => setError(String(reason)));
    setView(previous => ({ ...previous, ...state }));
  }, [agent]);
  const latest = useRef({ session, view, ready, busy });
  latest.current = { session, view, ready, busy };
  // Model and option changes never make the panel busy. The control follows the pointer at once,
  // only the last value is sent, and a rejected value rolls back to what the agent last accepted.
  const sendSetting = useCallback(async (key: string) => {
    const entry = pendingSettings.current.get(key);
    const current = latest.current;
    if (!entry || entry.inflight || entry.value === undefined || !current.session) return;
    clearTimeout(entry.timer); entry.timer = undefined;
    entry.inflight = true;
    // The agent takes one request at a time, so settings queue behind each other and a prompt waits for them.
    const previous = settingsQueue.current;
    let release = () => {};
    settingsQueue.current = new Promise<void>(resolve => { release = resolve; });
    await previous;
    const value = entry.value; entry.value = undefined;
    if (value === undefined) { entry.inflight = false; release(); return; }
    const connectionId = current.session.connection;
    const model = current.view.model; const config = current.view.configs.find(item => item.id === key);
    try {
      if (key === MODEL_KEY) {
        if (!model) return;
        const result = await request<unknown>({ action: "set_model", connection: connectionId, config_id: model.id, value });
        if (acpModel(result)?.current === value) remember(agent, "model", value);
        entry.accepted = value;
        if (live.current && entry.value === undefined) setView(previous => ({ ...previous, ...choices(result, previous.configs) }));
      } else {
        if (!config) return;
        const result = await request<unknown>(configRequest(connectionId, config, value));
        if (config.legacyMode || acpConfigs(result).some(item => item.id === key && item.current === value)) remember(agent, settingKey(config), value);
        entry.accepted = value;
        if (live.current && entry.value === undefined) setView(previous => config.legacyMode
          ? { ...previous, configs: previous.configs.map(item => item.id === key ? { ...item, current: value } : item) }
          : { ...previous, ...choices(result, previous.configs) });
      }
    } catch (e) {
      entry.value = undefined;
      if (live.current) {
        const accepted = entry.accepted;
        setView(previous => key === MODEL_KEY
          ? { ...previous, model: previous.model && { ...previous.model, current: accepted } }
          : { ...previous, configs: previous.configs.map(item => item.id === key ? { ...item, current: accepted } : item) });
        setError(String(e));
      }
    } finally {
      entry.inflight = false; release();
      if (entry.value !== undefined) void sendSetting(key);
      else if (pendingSettings.current.get(key) === entry) pendingSettings.current.delete(key);
    }
  }, [agent]);
  const changeSetting = useCallback((key: string, value: string, immediate: boolean) => {
    const { view: shown, session: active, ready: connected, busy: working } = latest.current;
    if (!active || !connected || working) return;
    const shownValue = key === MODEL_KEY ? shown.model?.current : shown.configs.find(item => item.id === key)?.current;
    if (shownValue === undefined) return;
    const entry = pendingSettings.current.get(key) ?? { accepted: shownValue, inflight: false };
    pendingSettings.current.set(key, entry);
    entry.value = value;
    clearTimeout(entry.timer);
    setView(previous => key === MODEL_KEY
      ? { ...previous, model: previous.model && { ...previous.model, current: value } }
      : { ...previous, configs: previous.configs.map(item => item.id === key ? { ...item, current: value } : item) });
    if (immediate) void sendSetting(key);
    else entry.timer = setTimeout(() => void sendSetting(key), SETTING_DEBOUNCE_MS);
  }, [sendSetting]);
  // Releasing the slider sends the last value without waiting for the debounce.
  useEffect(() => {
    const flush = () => { for (const [key, entry] of pendingSettings.current) if (entry.value !== undefined && !entry.inflight) void sendSetting(key); };
    document.addEventListener("pointerup", flush); document.addEventListener("pointercancel", flush);
    return () => { document.removeEventListener("pointerup", flush); document.removeEventListener("pointercancel", flush); };
  }, [sendSetting]);
  const setModel = useCallback((value: string) => { if (latest.current.view.model) changeSetting(MODEL_KEY, value, true); }, [changeSetting]);
  const setConfig = useCallback((id: string, value: string) => changeSetting(id, value, false), [changeSetting]);
  const settingsController = useMemo<AcpSettingsController>(() => ({
    agent,
    model: view.model,
    configs: view.configs,
    disabled: busy || !ready,
    setModel,
    setConfig,
  }), [agent, view.model, view.configs, busy, ready, setModel, setConfig]);
  useEffect(() => {
    onSettingsControllerChange?.(active ? settingsController : null);
    return () => onSettingsControllerChange?.(null);
  }, [active, onSettingsControllerChange, settingsController]);
  useEffect(() => { onConnectionChange?.(agent, ready); }, [agent, ready, onConnectionChange]);
  const lastNewSession = useRef(0);
  useEffect(() => {
    if (!active || !session || !ready || busy || lastNewSession.current === newSessionRequest) return;
    lastNewSession.current = newSessionRequest;
    setPrompt(""); setSwitchingSession(true);
    void run(async () => {
      if (sessionId) sessionHistory.current.set(sessionId, view.entries);
      const result = await request<unknown>({ action: "new_session", connection: session.connection });
      if (!live.current) return;
      const id = typeof result === "object" && result !== null && "sessionId" in result && typeof result.sessionId === "string" ? result.sessionId : "";
      setSessionId(id); setView({ ...emptyAcpView(), entries: [], model: acpModel(result), configs: acpConfigs(result) });
      setResumeHistoryUnavailable(false);
      setSession(previous => previous ? { ...previous, session: result, session_id: id } : previous);
      await restore(session.connection, result);
    }).finally(() => setSwitchingSession(false));
  }, [active, busy, newSessionRequest, ready, restore, run, session, sessionId, view.entries]);
  const dropSettings = () => { for (const entry of pendingSettings.current.values()) clearTimeout(entry.timer); pendingSettings.current.clear(); };
  const disconnect = () => void run(async () => {
    dropSettings();
    if (sessionId) sessionHistory.current.set(sessionId, view.entries);
    if (session) await request({ action: "disconnect", connection: session.connection });
    connection.current = null; setSession(null); setSessionId(""); setSessions([]); setSessionListSupported(false);
    setView(previous => ({ ...previous, connected: false, permissions: [], loginRunning: false, loginOutput: "" }));
  });
  const reconnect = (policy?: string) => {
    if (busy) return;
    setSwitchingSession(true);
    void run(async () => {
      const previousId = sessionId;
      dropSettings();
      if (previousId) sessionHistory.current.set(previousId, view.entries);
      // A failed poll can mean the backend already discarded this connection.
      if (connection.current) await request({ action: "disconnect", connection: connection.current }).catch(() => {});
      connection.current = null;
      setSession(null);
      const result = await request<AcpSession>({ action: "connect", agent, ...connectOptions(agent, policy) });
      if (!live.current) { void request({ action: "disconnect", connection: result.connection }); return; }
      if (policy) remember(agent, "launch", policy);
      connection.current = result.connection;
      setSession(result);
      setSessionId(result.session_id ?? "");
      setView({ ...emptyAcpView(), model: acpModel(result.session), configs: acpConfigs(result.session) });
      setResumeHistoryUnavailable(false);
      const capabilities = result.initialize.agentCapabilities;
      if (result.session && previousId && (capabilities?.loadSession === true || advertised(capabilities?.sessionCapabilities?.resume))) {
        const restored = await request<unknown>({ action: "load_session", connection: result.connection, session_id: previousId });
        if (!live.current) return;
        setSession({ ...result, session: restored, session_id: previousId });
        setSessionId(previousId);
        // load replays its history through poll; resume needs the locally cached messages.
        setView({ ...emptyAcpView(), entries: capabilities?.loadSession === true ? [] : (sessionHistory.current.get(previousId) ?? []), model: acpModel(restored), configs: acpConfigs(restored) });
        if (policy) await restore(result.connection, restored);
      } else if (result.session_error) setError(result.session_error);
      else { if (previousId) setError(t("acp.reconnectedNewSession")); await restore(result.connection, result.session); }
    }).finally(() => setSwitchingSession(false));
  };
  const authMethods = <div className="acp-auth-methods">{(session?.initialize.authMethods ?? []).map(method => <button type="button" key={method.id} disabled={busy || !view.connected} onClick={() => void run(async () => {
    const result = await request<unknown>({ action: "authenticate", connection: session?.connection, method_id: method.id });
    if (!live.current) return;
    setLoginInput("");
    setView({ ...emptyAcpView(), model: acpModel(result), configs: acpConfigs(result) });
    const restoredId = typeof result === "object" && result !== null && "sessionId" in result && typeof result.sessionId === "string" ? result.sessionId : "";
    setSessionId(restoredId);
    setSession(previous => previous ? { ...previous, session: result, session_id: restoredId, session_error: null } : previous);
    if (session) await restore(session.connection, result);
  })}>{method.name}</button>)}</div>;
  const send = () => {
    if (!ready || !prompt.trim() || busy) return;
    const text = prompt;
    follow.current = true;
    void run(async () => {
      setView(previous => ({ ...previous, settled: null, entries: [...previous.entries, { id: crypto.randomUUID(), kind: "user", text }] })); setPrompt("");
      for (const key of [...pendingSettings.current.keys()]) void sendSetting(key);
      while ([...pendingSettings.current.values()].some(entry => entry.inflight)) await settingsQueue.current;
      // Stop pressed while the settings were still going out: nothing reaches the agent.
      if (stopping.current) return;
      const result = await request<{ stopReason?: string }>({ action: "prompt", connection: session?.connection, text });
      if (result.stopReason !== "end_turn" && result.stopReason !== "cancelled" && !stopping.current) setError(t("acp.stopped", { reason: result.stopReason ?? "unknown" }));
    });
  };
  const slashQuery = prompt.match(/^\/([^\s]*)$/)?.[1];
  const commandMatches = slashQuery === undefined || commandsDismissed ? [] : view.commands.filter(command => command.name.toLowerCase().startsWith(slashQuery.toLowerCase()));
  const selectedCommandName = prompt.match(/^\/([\w.:-]+)(?:\s|$)/)?.[1];
  const selectedCommand = selectedCommandName ? view.commands.find(command => command.name === selectedCommandName) : undefined;
  const chooseCommand = (name: string) => {
    setPrompt(`/${name} `);
    setCommandsDismissed(true);
    setCommandIndex(0);
    requestAnimationFrame(() => composer.current?.focus());
  };
  const handleCommandKey = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (!commandMatches.length) return false;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      setCommandIndex(index => (index + (event.key === "ArrowDown" ? 1 : commandMatches.length - 1)) % commandMatches.length);
      return true;
    }
    if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey)) {
      chooseCommand(commandMatches[commandIndex % commandMatches.length].name);
      return true;
    }
    if (event.key === "Escape") { setCommandsDismissed(true); return true; }
    return false;
  };
  const groups: AcpEntry[][] = [];
  let turnTools: AcpEntry[] | undefined;
  for (const entry of view.entries) {
    if (entry.kind === "user") turnTools = undefined;
    if (entry.kind === "tool" && turnTools) turnTools.push(entry);
    else {
      const group = [entry]; groups.push(group);
      if (entry.kind === "tool") turnTools = group;
    }
  }
  return <div className="acp-panel" hidden={!active}>
    {session && !view.connected && <div className="acp-session-bar">
      <span className="acp-session-status" data-connected="false" role="status">{t("acp.disconnected")}</span>
      <button type="button" className="acp-reconnect" disabled={busy} onClick={() => reconnect()}>{t("acp.reconnect")}</button>
    </div>}
    {SHOW_SESSION_PICKER && session && <div className="acp-session-controls">
      {sessionListSupported && <label className="acp-session-picker"><span className="sr-only">{t("acp.sessions")}</span><select aria-label={t("acp.sessions")} value={sessionId} disabled={!ready || busy || switchingSession} onChange={event => {
          const nextSessionId = event.target.value;
          if (!nextSessionId || nextSessionId === sessionId) return;
          setSwitchingSession(true);
          void run(async () => {
            if (sessionId) sessionHistory.current.set(sessionId, view.entries);
            const capabilities = session.initialize.agentCapabilities;
            const resumeOnly = capabilities?.loadSession !== true && advertised(capabilities?.sessionCapabilities?.resume);
            const cached = sessionHistory.current.get(nextSessionId);
            const result = await request<unknown>({ action: "load_session", connection: session.connection, session_id: nextSessionId });
            if (!live.current) return;
            setSessionId(nextSessionId);
            setResumeHistoryUnavailable(resumeOnly && cached === undefined);
            setView({ ...emptyAcpView(), entries: resumeOnly ? (cached ?? []) : [], model: acpModel(result), configs: acpConfigs(result) });
            setSession(previous => previous ? { ...previous, session: result, session_id: nextSessionId } : previous);
          }).finally(() => setSwitchingSession(false));
        }}>
          {sessionId && !sessions.some(item => item.sessionId === sessionId) && <option value={sessionId}>{t("acp.currentSession")}</option>}
          {sessions.map(item => <option key={item.sessionId} value={item.sessionId}>{item.title || item.sessionId}</option>)}
        </select></label>}
    </div>}
    <div ref={messages} className="acp-conversation" tabIndex={0} aria-label={t("acp.conversation", { agent: label })} onScroll={event => {
      const node = event.currentTarget; follow.current = node.scrollHeight - node.scrollTop - node.clientHeight < 64;
    }}>
      {!session && <div className="acp-onboarding"><Icon name="audio" size={28} /><h3>{t("acp.connect", { agent: label })}</h3>
        <button className="btn-confirm" type="button" disabled={busy} onClick={() => void run(async () => {
          const result = await request<AcpSession>({ action: "connect", agent, ...connectOptions(agent) });
          if (!live.current) { void request({ action: "disconnect", connection: result.connection }); return; }
          connection.current = result.connection; setSessionId(result.session_id ?? ""); setView({ ...emptyAcpView(), model: acpModel(result.session), configs: acpConfigs(result.session) }); setResumeHistoryUnavailable(false); setSession(result);
          if (result.session_error) setError(result.session_error);
          else await restore(result.connection, result.session);
        })}>{busy ? t("acp.connecting") : t("acp.connect", { agent: label })}</button>
        {setup && <div className="acp-setup-progress" role="status">
          <p>{setup.phase === "extracting" ? t("acp.setupExtracting", { agent: label }) : t("acp.setupDownloading", { agent: label, done: String(megabytes(setup.downloaded)), total: String(megabytes(setup.total)) })}</p>
          {setup.phase === "downloading" && setup.total > 0 ? <progress value={setup.downloaded} max={setup.total} /> : <progress />}
        </div>}
      </div>}
      {session && !ready && view.connected && !view.loginRunning && Boolean(session.initialize.authMethods?.length) && (!error || /auth|login/i.test(error)) && <div className="acp-sign-in"><p>{t("acp.loginRequired")}</p>{authMethods}</div>}
      {resumeHistoryUnavailable && <p className="acp-history-unavailable" role="status">{t("acp.resumeHistoryUnavailable")}</p>}
      {view.loginRunning && <form className="acp-login" onSubmit={event => {
        event.preventDefault();
        void request({ action: "login_input", connection: session?.connection, text: loginInput + "\r" }).then(() => setLoginInput("")).catch(e => setError(String(e)));
      }}>
        <pre tabIndex={0} aria-label={t("acp.loginTerminal")}>{view.loginOutput}</pre>
        <label>{t("acp.loginInput")}<input name="acp-login-input" type="password" autoComplete="off" value={loginInput} onChange={event => setLoginInput(event.target.value)} /></label>
        <button type="submit">{t("acp.loginSubmit")}</button>
      </form>}
      {groups.map(group => group[0].kind === "tool" ? <PartnerActivityTimeline key={group[0].id} activity={acpTimeline(group, t)} /> : (() => {
        if (group[0].kind === "receipt") return null;
        const message = group[0] as AcpMessageEntry;
        return <PartnerMessageFrame as="article" key={message.id} messageId={message.id} role={message.kind === "user" ? "user" : "model"} className={`acp-message acp-message-${message.kind}`}>
          {message.kind === "text" && <span className="acp-avatar" aria-label={label}><Icon name="audio" size={18} /></span>}
          <div>{message.kind === "text" ? <PartnerResponse text={message.text} streaming={busy && message === view.entries.at(-1)} /> : message.text && <MarkdownMessage>{message.text}</MarkdownMessage>}
            {message.media?.map((media, index) => media.type === "image"
              ? <img key={`${message.id}-media-${index}`} className="acp-media-image" src={`data:${media.mimeType};base64,${media.data}`} alt={t("acp.imageOutput")} />
              : <audio key={`${message.id}-media-${index}`} className="acp-media-audio" controls preload="metadata" aria-label={t("acp.audioOutput")} src={`data:${media.mimeType};base64,${media.data}`} />)}
            {message.unsupported && <p className="acp-unsupported-content">{t("acp.unsupportedContent")}</p>}
          </div>
          {message.kind === "user" && <span className="acp-avatar" aria-hidden="true"><Icon name="user" size={16} /></span>}
        </PartnerMessageFrame>;
      })())}
      {view.settled && (view.settled.failed || !view.settled.settled) && <p role="status" className="ai-error-text">{t(view.settled.failed ? "acp.settledFailed" : "acp.settledIncomplete")}</p>}
      {busy && !turnTools && <p className="acp-working" role="status"><Icon name="loader" size={14} />{t("acp.working")}</p>}
      {view.plan.length > 0 && <section className="acp-plan" aria-label={t("acp.planTitle")}><strong>{t("acp.planTitle")}</strong><ol>{view.plan.map((step, index) => <li key={`${index}-${step}`}>{step}</li>)}</ol></section>}
      {view.permissions.map(item => <AcpPermissionCard key={item.id} item={item} answer={async (option_id) => {
        try {
          await request({action:"permission", connection:session?.connection, request_id:item.id, option_id});
          if (session?.connection === connection.current) setView(previous => ({...previous,
            permissions:previous.permissions.filter(p=>p.id!==item.id)}));
        } catch(error) { setError(String(error)); }
      }}/>)}
      {error && <p role="alert" className="ai-error-text">{error}</p>}
    </div>
    <PartnerComposer className="acp-composer" fieldClassName="acp-composer-field" label={t("aiDock.label")} name={`acp-prompt-${agent}`} value={prompt} placeholder={t("aiDock.label")} canEnter={ready && !busy} autoResize textareaRef={element => { composer.current = element; }} onChange={value => { setPrompt(value); setCommandIndex(0); setCommandsDismissed(false); }} onSubmit={send} beforeSendKeyDown={handleCommandKey}>
      {commandMatches.length > 0 && <div className="acp-command-menu" role="listbox" aria-label={t("acp.commands")}>
        {commandMatches.map((command, index) => <button type="button" role="option" aria-selected={index === commandIndex} key={command.name} onMouseDown={event => event.preventDefault()} onClick={() => chooseCommand(command.name)}>
          <span>/{command.name}</span>{command.description && <small>{command.description}</small>}
        </button>)}
      </div>}
      {selectedCommand?.hint && <small className="acp-argument-hint" role="status">{selectedCommand.hint}</small>}
      <div className="acp-composer-toolbar">
        <PartnerChoices provider={label} model={view.model} configs={view.configs} disabled={!ready || busy} onModel={setModel} onConfig={setConfig} onDisconnect={session && view.connected ? disconnect : undefined}
          launch={agent === "opencode" ? {current:connectOptions(agent).opencode_permission ?? "default", change:value=>reconnect(value)} : undefined}>{menuExtra}</PartnerChoices>
        {busy && session ? <button className="acp-send" type="button" aria-label={t("acp.stop")} title={t("acp.stop")} onClick={() => { stopping.current = true; void request({ action: "cancel", connection: session.connection }).catch(e => { stopping.current = false; setError(String(e)); }); }}><Icon name="stop" /></button>
          : <button className="acp-send" type="submit" aria-label={t("partner.send")} title={t("partner.send")} disabled={!ready || !prompt.trim()}><Icon name="send" /></button>}
      </div>
    </PartnerComposer>
  </div>;
}
