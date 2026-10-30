import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { acpAgentLabel, acpConfigs, acpModel, applyAcpEvents, emptyAcpView, type AcpAgent, type AcpEntry, type AcpMessageEntry, type AcpSession, type AcpSessionInfo, type AcpSettingsController } from "../acp";
import { MarkdownMessage } from "./MarkdownMessage";
import { Icon } from "./Icon";
import PartnerActivityTimeline from "./PartnerActivityTimeline";
import { PartnerComposer } from "./PartnerComposer";
import { PartnerMessageFrame } from "./PartnerMessageFrame";
import type { ActivityEntry, PartnerActivity } from "../partnerActivity";
import type { KeyboardEvent } from "react";
import type { MessageKey } from "../locales/en";
import "../acp.css";
import { exhibitionStartTicket, runExhibitionPartner, type ExhibitionContext, type ExhibitionProgress } from "../exhibition";
const request = <T,>(value: object): Promise<T> => invoke<T>("acp_request", { request: value });
const advertised = (value: unknown): boolean => value !== null && typeof value === "object" && !Array.isArray(value);

const activityMethods: Record<string, string> = {
  get_project_overview: "project_summary", get_track_detail: "inspect_track",
  get_command_schema: "find_tools", get_agent_tool_schema: "find_tools", get_capabilities: "find_tools", get_parameter_metadata: "find_tools",
  get_history: "read_observation", get_factory_instrument_catalog: "list_sounds",
  load_factory_instrument: "set_instrument", load_factory_drum_kit: "set_instrument",
  execute_commands: "edit_commands", propose_commands: "edit_commands", render_preview: "measure_mix", compare_preview: "measure_mix", analyze_project: "measure_mix", analyze_audio: "measure_mix", read_production_skill: "read_skill",
  start_analysis_job: "measure_mix", get_analysis_job_status: "measure_mix",
};
function acpTimeline(entries: AcpEntry[], settled: ReturnType<typeof emptyAcpView>["settled"], t: (key: MessageKey, params?: Record<string, string | number>) => string): PartnerActivity {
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
    const instrument = input.instrument === "builtin:float.drums" ? t("drums.title") : input.instrument === "builtin:float.synth" ? t("synth.title") : input.instrument === "builtin:float.sampler" ? t("sampler.title") : input.instrument;
    const detail = [instrument, input.bars ? t("acp.activityBars", { bars: String(input.bars) }) : "", typeof input.gain_db === "number" ? `${input.gain_db} dB` : "", input.kind, input.skill_id, input.method,
      typeof outcome.frames === "number" && typeof outcome.sample_rate === "number" && outcome.sample_rate > 0 ? `${(outcome.frames / outcome.sample_rate).toFixed(2)} s` : "",
      typeof outcome.true_peak_dbtp === "number" ? `${outcome.true_peak_dbtp.toFixed(2)} dBTP` : "", typeof outcome.integrated_lufs === "number" ? `${outcome.integrated_lufs.toFixed(2)} LUFS` : "",
      typeof outcome.track_count === "number" && typeof outcome.note_count === "number" ? t("acp.activityProject", { tracks: outcome.track_count, notes: outcome.note_count }) : "",
      typeof outcome.base_revision === "number" && typeof outcome.revision === "number" ? `${outcome.base_revision} → ${outcome.revision}` : typeof outcome.revision === "number" ? `revision ${outcome.revision}` : "",
      typeof outcome.render_scope === "string" ? `scope ${outcome.render_scope.replace(/_/g, " ")}` : "",
      typeof outcome.measurement_revision === "number" ? `measurement r${outcome.measurement_revision}` : "",
      typeof outcome.observed_revision === "number" && typeof outcome.measurement_revision === "number" && outcome.observed_revision !== outcome.measurement_revision ? `observed r${outcome.observed_revision}` : "",
      outcome.recovered === true && outcome.result_source === "persisted_record" ? "persisted record" : "",
      outcome.recovered === true && outcome.result_verification === "not_reverified" ? "not reverified" : "",
      typeof outcome.range_start_sample === "number" && typeof outcome.range_end_sample === "number" ? `range ${outcome.range_start_sample}\u2013${outcome.range_end_sample} samples` : "",
      typeof outcome.project_end_sample === "number" ? `project end ${outcome.project_end_sample} samples` : "",
      outcome.fidelity_status ? `fidelity ${outcome.fidelity_status}` : "",
      typeof outcome.clipping_interval_count === "number" ? `clipping ${outcome.clipping_interval_count}` : "",
      outcome.full_project_analysis === false ? "partial project" : outcome.full_project_analysis === true ? "full project" : "",
      typeof outcome.change_count === "number" ? t("acp.activityChanges", { count: outcome.change_count }) : "", outcome.error_code, outcome.error_message, outcome.summary,
      outcome.commit_applied === true || outcome.outcome === "committed_save_failed" ? t("acp.activityCommitted") : "", outcome.truncated === true ? t("analysis.truncated") : ""].filter(Boolean).map(String).join(" · ");
    const customLabel = jobLabel ?? (method === "analyze_audio" ? t("acp.activityMeasurement") : method === "execute_commands" && typeof input.label === "string" ? input.label : /[\u3040-\u30ff\u3400-\u9fff]/u.test(method) ? method : undefined);
    return { kind: "step", id: `acp-${entry.id}`, stepId: entry.id, tool: activityMethods[method] ?? method, status, label: customLabel, target: typeof target === "string" ? target : undefined, detail };
  });
  if (settled) {
    const status = settled.failed || !settled.settled ? "failed" : "ok";
    const detail = [settled.failed ? t("acp.settledFailed") : "", settled.pendingImports ? t("acp.pendingImports", { count: settled.pendingImports }) : "", settled.exportPending ? t("acp.pendingExport") : "", typeof settled.revision === "number" ? `revision ${settled.revision}` : ""].filter(Boolean).join(" · ");
    timeline.push({ kind: "notice", id: "acp-settled", status, title: t(status === "ok" ? "acp.settledOk" : "acp.settledIncomplete"), detail: detail || t("acp.settledOkDetail") });
  }
  return { requestId: "acp", entries: timeline, stage: "finished" };
}

export default function ExternalPartnerPanel({ agent, active, onBusy, onSettingsControllerChange, exhibition = false, locked = false }: { agent: AcpAgent; active: boolean; onBusy: (busy: boolean) => void; onSettingsControllerChange?: (controller: AcpSettingsController | null) => void; exhibition?: boolean; locked?: boolean }) {
  const { t } = useI18n();
  const [session, setSession] = useState<AcpSession | null>(null);
  const [sessionId, setSessionId] = useState("");
  const [sessions, setSessions] = useState<AcpSessionInfo[]>([]);
  const [sessionListSupported, setSessionListSupported] = useState(false);
  const [resumeHistoryUnavailable, setResumeHistoryUnavailable] = useState(false);
  const [view, setView] = useState(emptyAcpView);
  const [consent, setConsent] = useState(false);
  const [busy, setBusy] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [loginInput, setLoginInput] = useState("");
  const [commandsDismissed, setCommandsDismissed] = useState(false);
  const [switchingSession, setSwitchingSession] = useState(false);
  const [error, setError] = useState("");
  const live = useRef(true);
  const connection = useRef<string | null>(null);
  const operation = useRef(false);
  const stopping = useRef(false);
  const messages = useRef<HTMLDivElement | null>(null);
  const composer = useRef<HTMLTextAreaElement | null>(null);
  const sessionHistory = useRef(new Map<string, AcpEntry[]>());
  const [commandIndex, setCommandIndex] = useState(0);
  const follow = useRef(true);
  const exhibitionStarted = useRef(false);
  const exhibitionContext = useRef<ExhibitionContext | null>(null);
  const exhibitionIntentionalStop = useRef(false);
  const reportExhibition = useCallback(async (progress: ExhibitionProgress) => {
    const response = await fetch("/exhibition/progress", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(progress) });
    if (!response.ok) throw new Error("展示の進行情報を送れませんでした。");
  }, []);
  const label = acpAgentLabel(agent);
  const ready = Boolean(session?.session && view.connected && view.authKind !== "none");
  useEffect(() => {
    live.current = true;
    return () => { live.current = false; if (connection.current) void request({ action: "disconnect", connection: connection.current }).catch(() => {}); };
  }, []);
  useEffect(() => { if (messages.current && follow.current) messages.current.scrollTop = messages.current.scrollHeight; }, [view.entries]);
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
        if (exhibition && result.events.some(event => typeof event === "object" && event !== null && "type" in event && event.type === "permission")) {
          if (exhibitionContext.current) await reportExhibition({ runtimeId: exhibitionContext.current.runtimeId, failed: true });
          await request({ action: "disconnect", connection: session.connection });
        }
        if (!result.connected) { setView(previous => ({ ...previous, connected: false, permissions: [], loginRunning: false, loginOutput: "" }));
          if (exhibitionContext.current && !exhibitionIntentionalStop.current) void reportExhibition({ runtimeId: exhibitionContext.current.runtimeId, failed: true }).catch(() => {});
          return; }
      } catch (e) { if (!stopped) { if (!exhibitionIntentionalStop.current) setError(String(e)); setView(previous => ({ ...previous, connected: false, permissions: [], loginRunning: false, loginOutput: "" })); } return; }
      if (!stopped) timer = setTimeout(() => void poll(), 250);
    };
    void poll(); return () => { stopped = true; clearTimeout(timer); };
  }, [session, switchingSession, exhibition, reportExhibition]);
  useEffect(() => {
    if (!session?.session) { setSessions([]); setSessionListSupported(false); return; }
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
  useEffect(() => {
    if (!exhibition || !active || agent !== "codex" || exhibitionStarted.current) return;
    exhibitionStarted.current = true;
    void run(async () => {
      try {
        const response = await fetch("/exhibition/context", { method: "POST", headers: { "X-Exhibition-Start": exhibitionStartTicket() ?? "" } });
        if (!response.ok) throw new Error("展示セッションがありません。");
        const context: ExhibitionContext = await response.json();
        exhibitionContext.current = context;
        setConsent(context.cloudConsent);
        await runExhibitionPartner(context, {
          request,
          connected(result) {
            if (!live.current) { void request({ action: "disconnect", connection: result.connection }); throw new Error("展示画面を閉じました。"); }
            connection.current = result.connection;
            setSession(result); setSessionId(result.session_id ?? "");
            setView({ ...emptyAcpView(), model: acpModel(result.session), configs: acpConfigs(result.session) });
          },
          configured(result) { setView(previous => ({ ...previous, model: acpModel(result), configs: acpConfigs(result) })); },
          message(text) { setView(previous => ({ ...previous, settled: null, entries: [...previous.entries, { id: crypto.randomUUID(), kind: "user", text }] })); },
          progress: reportExhibition,
          observe: () => invoke("query_state"),
          intentionalStop: () => { exhibitionIntentionalStop.current = true; },
        });
      } catch (error) {
        if (exhibitionContext.current) await reportExhibition({ runtimeId: exhibitionContext.current.runtimeId, failed: true }).catch(() => {});
        throw error;
      }
    });
  }, [exhibition, active, agent, run, reportExhibition]);
  const setModel = useCallback((value: string) => {
    const model = view.model;
    if (!model || !session || busy || !ready) return;
    void run(async () => {
      const result = await request<unknown>({ action: "set_model", connection: session.connection, config_id: model.id, value });
      if (live.current) setView(previous => ({ ...previous, model: acpModel(result) }));
    });
  }, [view.model, session, busy, ready, run]);
  const setConfig = useCallback((id: string, value: string) => {
    const config = view.configs.find(item => item.id === id);
    if (!config || !session || busy || !ready) return;
    void run(async () => {
      const result = await request<unknown>({ action: "set_config", connection: session.connection, config_id: id, value });
      if (live.current) setView(previous => applyAcpEvents(previous, [{ type: "update", update: { sessionUpdate: "config_option_update", ...objectConfigResult(result) } }]));
    });
  }, [view.configs, session, busy, ready, run]);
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
  const disconnect = () => void run(async () => {
    if (sessionId) sessionHistory.current.set(sessionId, view.entries);
    if (session) await request({ action: "disconnect", connection: session.connection });
    connection.current = null; setSession(null); setSessionId(""); setSessions([]); setSessionListSupported(false);
    setView(previous => ({ ...previous, connected: false, permissions: [], loginRunning: false, loginOutput: "" }));
  });
  const reconnect = () => {
    if (busy || !consent) return;
    setSwitchingSession(true);
    void run(async () => {
      const previousId = sessionId;
      if (previousId) sessionHistory.current.set(previousId, view.entries);
      // A failed poll can mean the backend already discarded this connection.
      if (connection.current) await request({ action: "disconnect", connection: connection.current }).catch(() => {});
      connection.current = null;
      setSession(null);
      const result = await request<AcpSession>({ action: "connect", agent, cloud_consent: consent });
      if (!live.current) { void request({ action: "disconnect", connection: result.connection }); return; }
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
      } else if (result.session_error) setError(result.session_error);
      else if (previousId) setError(t("acp.reconnectedNewSession"));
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
  })}>{method.name}</button>)}</div>;
  const send = () => {
    if (!ready || !prompt.trim() || busy) return;
    const text = prompt;
    follow.current = true;
    void run(async () => {
      setView(previous => ({ ...previous, settled: null, entries: [...previous.entries, { id: crypto.randomUUID(), kind: "user", text }] })); setPrompt("");
      const result = await request<{ stopReason?: string }>({ action: "prompt", connection: session?.connection, text });
      if (result.stopReason !== "end_turn") setError(t("acp.stopped", { reason: result.stopReason ?? "unknown" }));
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
  for (const entry of view.entries) {
    const last = groups.at(-1);
    if (entry.kind === "tool" && last?.[0].kind === "tool") last.push(entry);
    else groups.push([entry]);
  }
  return <fieldset disabled={locked} className="acp-panel" hidden={!active} style={{ border: 0, padding: 0, margin: 0, minWidth: 0 }}>
    {session && <div className="acp-session-bar">
      <span className="acp-session-status" data-connected={ready} role="status">{view.connected ? (ready ? `${t("acp.connected")}${view.authLabel ? ` · ${view.authLabel}` : ""}` : (view.authLabel || (error && !/auth|login/i.test(error) ? t("acp.stepFailed") : t("acp.loginRequired")))) : t("acp.disconnected")}</span>
      {!view.connected && <button type="button" className="acp-reconnect" disabled={busy} onClick={reconnect}>{t("acp.reconnect")}</button>}
      <div className="acp-session-controls">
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
        <button type="button" className="acp-new-session" disabled={!ready || busy || switchingSession} onClick={() => {
          setSwitchingSession(true);
          void run(async () => {
            if (sessionId) sessionHistory.current.set(sessionId, view.entries);
            const result = await request<unknown>({ action: "new_session", connection: session.connection });
            if (!live.current) return;
            const id = typeof result === "object" && result !== null && "sessionId" in result && typeof result.sessionId === "string" ? result.sessionId : "";
            setSessionId(id);
            setView({ ...emptyAcpView(), model: acpModel(result), configs: acpConfigs(result) });
            setResumeHistoryUnavailable(false);
            setSession(previous => previous ? { ...previous, session: result, session_id: id } : previous);
          }).finally(() => setSwitchingSession(false));
        }}>{t("acp.newSession")}</button>
      </div>
      <details className="acp-account-menu" onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); event.currentTarget.open = false; event.currentTarget.querySelector("summary")?.focus(); } }} onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) event.currentTarget.open = false; }}><summary aria-label={t("partner.settings")} title={t("partner.settings")}><Icon name="more" /></summary>
        <div className="acp-account-popover"><p>{view.authLabel || label}</p>{ready && authMethods}<button type="button" disabled={busy} onClick={disconnect}>{t("acp.disconnect")}</button></div>
      </details>
    </div>}
    <div ref={messages} className="acp-conversation" tabIndex={0} aria-label={t("acp.conversation", { agent: label })} onScroll={event => {
      const node = event.currentTarget; follow.current = node.scrollHeight - node.scrollTop - node.clientHeight < 64;
    }}>
      {!session && <div className="acp-onboarding"><Icon name="audio" size={28} /><h3>{t("acp.connect", { agent: label })}</h3><p>{t("acp.description", { agent: label })}</p>
        <label className="acp-consent"><input name={`acp-consent-${agent}`} type="checkbox" checked={consent} onChange={event => setConsent(event.target.checked)} disabled={busy} />{t("acp.consent", { agent: label })}</label>
        <button className="btn-confirm" type="button" disabled={!consent || busy} onClick={() => void run(async () => {
          const result = await request<AcpSession>({ action: "connect", agent, cloud_consent: consent });
          if (!live.current) { void request({ action: "disconnect", connection: result.connection }); return; }
          connection.current = result.connection; setSessionId(result.session_id ?? ""); setView({ ...emptyAcpView(), model: acpModel(result.session), configs: acpConfigs(result.session) }); setResumeHistoryUnavailable(false); setSession(result);
          if (result.session_error) setError(result.session_error);
        })}>{busy ? t("acp.connecting") : t("acp.connect", { agent: label })}</button>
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
      {ready && !groups.length && <p className="acp-empty">{t("partner.noHistory")}</p>}
      {groups.map(group => group[0].kind === "tool" ? <PartnerActivityTimeline key={group[0].id} activity={acpTimeline(group, null, t)} /> : (() => {
        const message = group[0] as AcpMessageEntry;
        return <PartnerMessageFrame as="article" key={message.id} messageId={message.id} role={message.kind === "user" ? "user" : "model"} className={`acp-message acp-message-${message.kind}`}>
          {message.kind === "text" && <span className="acp-avatar" aria-label={label}><Icon name="audio" size={18} /></span>}
          <div>{message.text && <MarkdownMessage>{message.text}</MarkdownMessage>}
            {message.media?.map((media, index) => media.type === "image"
              ? <img key={`${message.id}-media-${index}`} className="acp-media-image" src={`data:${media.mimeType};base64,${media.data}`} alt={t("acp.imageOutput")} />
              : <audio key={`${message.id}-media-${index}`} className="acp-media-audio" controls preload="metadata" aria-label={t("acp.audioOutput")} src={`data:${media.mimeType};base64,${media.data}`} />)}
            {message.unsupported && <p className="acp-unsupported-content">{t("acp.unsupportedContent")}</p>}
          </div>
          {message.kind === "user" && <span className="acp-avatar" aria-hidden="true"><Icon name="user" size={16} /></span>}
        </PartnerMessageFrame>;
      })())}
      {view.settled && <PartnerActivityTimeline activity={acpTimeline([], view.settled, t)} />}
      {busy && <p className="acp-working" role="status"><Icon name="loader" size={14} />{t("acp.working")}</p>}
      {view.plan.length > 0 && <section className="acp-plan" aria-label={t("acp.planTitle")}><strong>{t("acp.planTitle")}</strong><ol>{view.plan.map((step, index) => <li key={`${index}-${step}`}>{step}</li>)}</ol></section>}
      {view.permissions.map(permission => <section key={permission.id} className="acp-permission" aria-label={t("acp.permission")}>
        <strong>{t("acp.permission")}</strong><p>{permission.title}</p><details><summary>{t("acp.details")}</summary><pre>{permission.detail}</pre></details>
        <div className="acp-actions">{permission.options.map(option => <button key={option.id} type="button" onClick={() => {
          void request({ action: "permission", connection: session?.connection, request_id: permission.id, option_id: option.id }).then(() => setView(previous => ({ ...previous, permissions: previous.permissions.filter(p => p.id !== permission.id) }))).catch(e => setError(String(e)));
        }}>{option.name}</button>)}</div>
      </section>)}
      {view.overflow && <p role="alert">{t("acp.disconnected")}</p>}
      {error && <p role="alert" className="ai-error-text">{error}</p>}
    </div>
    <PartnerComposer className="acp-composer" fieldClassName="acp-composer-field" label={t("aiDock.label")} name={`acp-prompt-${agent}`} value={prompt} placeholder={t("aiDock.placeholder")} canEnter={ready && !busy} autoResize textareaRef={element => { composer.current = element; }} onChange={value => { setPrompt(value); setCommandIndex(0); setCommandsDismissed(false); }} onSubmit={send} beforeSendKeyDown={handleCommandKey}>
      {commandMatches.length > 0 && <div className="acp-command-menu" role="listbox" aria-label={t("acp.commands")}>
        {commandMatches.map((command, index) => <button type="button" role="option" aria-selected={index === commandIndex} key={command.name} onMouseDown={event => event.preventDefault()} onClick={() => chooseCommand(command.name)}>
          <span>/{command.name}</span>{command.description && <small>{command.description}</small>}
        </button>)}
        <small>{t("acp.commandHint")}</small>
      </div>}
      {selectedCommand?.hint && <small className="acp-argument-hint" role="status">{selectedCommand.hint}</small>}
      <div className="acp-composer-toolbar">
        {view.model ? <label className="acp-model"><span>{t("acp.model")}</span><select aria-label={t("acp.model")} value={view.model.current} disabled={!ready || busy} onChange={event => setModel(event.target.value)}>{view.model.options.map(option => <option key={option.value} value={option.value}>{option.group ? `${option.group} · ` : ""}{option.name}</option>)}</select></label>
          : <span className="acp-model-unavailable">{t("acp.modelUnavailable")}</span>}
        {view.configs.length > 0 && <details className="acp-config-menu" onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); event.currentTarget.open = false; event.currentTarget.querySelector("summary")?.focus(); } }} onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) event.currentTarget.open = false; }}><summary aria-label={t("acp.configuration")} title={t("acp.configuration")}><Icon name="settings" size={16} /></summary>
          <div className="acp-config-popover">{view.configs.map(config => <label key={config.id} className="acp-model"><span>{config.name}</span><select aria-label={config.name} value={config.current} disabled={busy || !ready} onChange={event => setConfig(config.id, event.target.value)}>{config.options.map(option => <option key={option.value} value={option.value}>{option.group ? `${option.group} · ` : ""}{option.name}</option>)}</select></label>)}</div>
        </details>}
        {busy && session ? <button className="acp-send" type="button" aria-label={t("acp.stop")} title={t("acp.stop")} onClick={() => { stopping.current = true; void request({ action: "cancel", connection: session.connection }).catch(e => { stopping.current = false; setError(String(e)); }); }}><Icon name="stop" /></button>
          : <button className="acp-send" type="submit" aria-label={t("partner.send")} title={t("partner.send")} disabled={!ready || !prompt.trim()}><Icon name="send" /></button>}
      </div>
    </PartnerComposer>
  </fieldset>;
}

function objectConfigResult(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object" ? value as Record<string, unknown> : {};
}
