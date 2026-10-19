import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { acpModel, applyAcpEvents, emptyAcpView, type AcpAgent, type AcpEntry, type AcpSession } from "../acp";
import { MarkdownMessage } from "./MarkdownMessage";
import { Icon } from "./Icon";
import { stepLabel } from "./PartnerActivityTimeline";
import { handleImeEnterKeyDown, imeCompositionEnded, imeCompositionStarted, imeConfirmationTaskEnded, imeEnterKeyUp, type ImeEnterState } from "../imeEnter";
import "../acp.css";
const request = <T,>(value: object): Promise<T> => invoke<T>("acp_request", { request: value });

const activityMethods: Record<string, string> = {
  get_project_overview: "project_summary", get_track_detail: "inspect_track",
  get_command_schema: "find_tools", get_agent_tool_schema: "find_tools", get_capabilities: "find_tools", get_parameter_metadata: "find_tools",
  get_history: "read_observation", get_factory_instrument_catalog: "list_sounds",
  load_factory_instrument: "set_instrument", load_factory_drum_kit: "set_instrument",
  execute_commands: "edit_commands", propose_commands: "edit_commands", render_preview: "measure_mix", compare_preview: "measure_mix", analyze_project: "measure_mix", analyze_audio: "measure_mix", read_production_skill: "read_skill",
};
function Progress({ entries }: { entries: AcpEntry[] }) {
  const { t } = useI18n();
  return <ol className="acp-progress">{entries.map(entry => {
    const status = entry.status === "completed" ? "ok" : entry.status === "failed" ? "failed" : "running";
    const tool = entry.facts?.method ?? (entry.title ?? "").split(/[./:]/).at(-1) ?? "";
    const input = entry.facts?.input ?? {}; const outcome = entry.facts?.outcome ?? {};
    const target = input.track ?? input.name;
    const label = tool === "analyze_audio" ? t("acp.activityMeasurement") : tool === "execute_commands" && input.label ? String(input.label) : /[\u3040-\u30ff\u3400-\u9fff]/u.test(tool) ? tool : stepLabel(activityMethods[tool] ?? tool, status, t);
    const instrument = input.instrument === "builtin:float.drums" ? t("drums.title") : input.instrument === "builtin:float.synth" ? t("synth.title") : input.instrument === "builtin:float.sampler" ? t("sampler.title") : input.instrument;
    const description = [instrument, input.bars ? t("acp.activityBars", { bars: String(input.bars) }) : "", typeof input.gain_db === "number" ? `${input.gain_db} dB` : "", input.kind, input.skill_id, input.method].filter(Boolean).join(" · ");
    const result = typeof outcome.track_count === "number" && typeof outcome.note_count === "number" ? t("acp.activityProject", { tracks: outcome.track_count, notes: outcome.note_count }) : "";
    const measurement = [typeof outcome.frames === "number" && typeof outcome.sample_rate === "number" && outcome.sample_rate > 0 ? `${(outcome.frames / outcome.sample_rate).toFixed(2)} s` : "", typeof outcome.true_peak_dbtp === "number" ? `${outcome.true_peak_dbtp.toFixed(2)} dBTP` : "", typeof outcome.integrated_lufs === "number" ? `${outcome.integrated_lufs.toFixed(2)} LUFS` : ""].filter(Boolean).join(" · ");
    const revision = typeof outcome.base_revision === "number" && typeof outcome.revision === "number" ? `${outcome.base_revision} → ${outcome.revision}` : outcome.revision ?? outcome.observed_revision;
    return <li key={entry.id} data-status={status}>
      <details><summary><span>{label}{target ? ` · ${target}` : ""}</span><Icon name="chevronDown" size={14} /></summary>
        {description && <p>{description}</p>}

        <p>{t(status === "ok" ? "acp.stepCompleted" : status === "failed" ? "acp.stepFailed" : "acp.stepRunning")}{typeof revision === "number" || typeof revision === "string" ? ` · revision ${revision}` : ""}</p>
        {outcome.error_code && <p>{String(outcome.error_code)}</p>}
        {outcome.commit_applied === true && <p>{t("acp.activityCommitted")}</p>}
      </details>
      {description && <p className="acp-progress-description">{description}</p>}
      {measurement && <p className="acp-progress-result">{measurement}</p>}
      {outcome.truncated === true && <p className="acp-progress-result">{t("analysis.truncated")}</p>}
      {outcome.summary && <p className="acp-progress-result">{String(outcome.summary)}</p>}
      {outcome.error_message && <p className="acp-progress-result">{String(outcome.error_message)}</p>}
      {(outcome.commit_applied === true || outcome.outcome === "committed_save_failed") && <p className="acp-progress-result">{t("acp.activityCommitted")}</p>}
      {status !== "running" && result && !["find_tools", "read_skill", "list_sounds"].includes(activityMethods[tool] ?? tool) && <p className="acp-progress-result">{result}{typeof outcome.change_count === "number" ? ` · ${t("acp.activityChanges", { count: outcome.change_count })}` : ""}</p>}
    </li>;
  })}</ol>;
}

export default function ExternalPartnerPanel({ agent, active, onBusy }: { agent: AcpAgent; active: boolean; onBusy: (busy: boolean) => void }) {
  const { t } = useI18n();
  const [session, setSession] = useState<AcpSession | null>(null);
  const [view, setView] = useState(emptyAcpView);
  const [consent, setConsent] = useState(false);
  const [busy, setBusy] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [loginInput, setLoginInput] = useState("");
  const [error, setError] = useState("");
  const live = useRef(true);
  const connection = useRef<string | null>(null);
  const operation = useRef(false);
  const stopping = useRef(false);
  const messages = useRef<HTMLDivElement | null>(null);
  const follow = useRef(true);
  const ime = useRef<ImeEnterState>("idle");
  const imeEpoch = useRef(0);
  const label = agent === "codex" ? "Codex" : "Claude Agent";
  const ready = Boolean(session?.session && view.connected && view.authKind !== "none");
  useEffect(() => {
    live.current = true;
    return () => { live.current = false; imeEpoch.current++; if (connection.current) void request({ action: "disconnect", connection: connection.current }).catch(() => {}); };
  }, []);
  useEffect(() => { if (messages.current && follow.current) messages.current.scrollTop = messages.current.scrollHeight; }, [view.entries]);
  useEffect(() => {
    if (!session) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const result = await request<{ events: unknown[]; connected: boolean }>({ action: "poll", connection: session.connection });
        if (stopped) return;
        if (result.events.length) setView(previous => applyAcpEvents(previous, result.events));
        if (!result.connected) { setView(previous => ({ ...previous, connected: false, permissions: [], loginRunning: false, loginOutput: "" })); return; }
      } catch (e) { if (!stopped) setError(String(e)); return; }
      if (!stopped) timer = setTimeout(() => void poll(), 250);
    };
    void poll(); return () => { stopped = true; clearTimeout(timer); };
  }, [session]);
  useEffect(() => {
    if (view.overflow && session) void request({ action: "disconnect", connection: session.connection }).catch(() => {});
  }, [view.overflow, session]);
  const run = async (work: () => Promise<void>) => {
    if (operation.current) return;
    operation.current = true; stopping.current = false; setBusy(true); onBusy(true); setError("");
    try { await work(); } catch (e) { if (live.current && !stopping.current) setError(String(e)); }
    finally { operation.current = false; if (live.current) setBusy(false); onBusy(false); }
  };
  const disconnect = () => void run(async () => {
    if (session) await request({ action: "disconnect", connection: session.connection });
    connection.current = null; setSession(null);
    setView(previous => ({ ...previous, connected: false, permissions: [], loginRunning: false, loginOutput: "" }));
  });
  const authMethods = <div className="acp-auth-methods">{(session?.initialize.authMethods ?? []).map(method => <button type="button" key={method.id} disabled={busy || !view.connected} onClick={() => void run(async () => {
    const result = await request<unknown>({ action: "authenticate", connection: session?.connection, method_id: method.id });
    if (!live.current) return;
    setLoginInput("");
    setView({ ...emptyAcpView(), model: acpModel(result) });
    setSession(previous => previous ? { ...previous, session: result, session_error: null } : previous);
  })}>{method.name}</button>)}</div>;
  const send = () => {
    if (!ready || !prompt.trim() || busy) return;
    const text = prompt;
    follow.current = true;
    void run(async () => {
      setView(previous => ({ ...previous, entries: [...previous.entries, { id: crypto.randomUUID(), kind: "user", text }] })); setPrompt("");
      const result = await request<{ stopReason?: string }>({ action: "prompt", connection: session?.connection, text });
      if (result.stopReason !== "end_turn") setError(t("acp.stopped", { reason: result.stopReason ?? "unknown" }));
    });
  };
  const groups: AcpEntry[][] = [];
  for (const entry of view.entries) {
    const last = groups.at(-1);
    if (entry.kind === "tool" && last?.[0].kind === "tool") last.push(entry);
    else groups.push([entry]);
  }
  return <div className="acp-panel" hidden={!active}>
    {session && <div className="acp-session-bar">
      <span className="acp-session-status" data-connected={ready} role="status">{view.connected ? (ready ? `${t("acp.connected")}${view.authLabel ? ` · ${view.authLabel}` : ""}` : (view.authLabel || t("acp.loginRequired"))) : t("acp.disconnected")}</span>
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
          connection.current = result.connection; setView({ ...emptyAcpView(), model: acpModel(result.session) }); setSession(result);
          if (result.session_error) setError(result.session_error);
        })}>{busy ? t("acp.connecting") : t("acp.connect", { agent: label })}</button>
      </div>}
      {session && !ready && view.connected && !view.loginRunning && <div className="acp-sign-in"><p>{t("acp.loginRequired")}</p>{authMethods}</div>}
      {view.loginRunning && <form className="acp-login" onSubmit={event => {
        event.preventDefault();
        void request({ action: "login_input", connection: session?.connection, text: loginInput + "\r" }).then(() => setLoginInput("")).catch(e => setError(String(e)));
      }}>
        <pre tabIndex={0} aria-label={t("acp.loginTerminal")}>{view.loginOutput}</pre>
        <label>{t("acp.loginInput")}<input name="acp-login-input" type="password" autoComplete="off" value={loginInput} onChange={event => setLoginInput(event.target.value)} /></label>
        <button type="submit">{t("acp.loginSubmit")}</button>
      </form>}
      {ready && !groups.length && <p className="acp-empty">{t("partner.noHistory")}</p>}
      {groups.map(group => group[0].kind === "tool" ? <Progress key={group[0].id} entries={group} /> : <article key={group[0].id} className={`acp-message acp-message-${group[0].kind}`}>
        {group[0].kind === "text" && <span className="acp-avatar" aria-label={label}><Icon name="audio" size={18} /></span>}<div><MarkdownMessage>{group[0].text}</MarkdownMessage></div>{group[0].kind === "user" && <span className="acp-avatar" aria-hidden="true"><Icon name="user" size={16} /></span>}
      </article>)}
      {busy && <p className="acp-working" role="status"><Icon name="loader" size={14} />{t("acp.working")}</p>}
      {view.permissions.map(permission => <section key={permission.id} className="acp-permission" aria-label={t("acp.permission")}>
        <strong>{t("acp.permission")}</strong><p>{permission.title}</p><details><summary>{t("acp.details")}</summary><pre>{permission.detail}</pre></details>
        <div className="acp-actions">{permission.options.map(option => <button key={option.id} type="button" onClick={() => {
          void request({ action: "permission", connection: session?.connection, request_id: permission.id, option_id: option.id }).then(() => setView(previous => ({ ...previous, permissions: previous.permissions.filter(p => p.id !== permission.id) }))).catch(e => setError(String(e)));
        }}>{option.name}</button>)}</div>
      </section>)}
      {view.overflow && <p role="alert">{t("acp.disconnected")}</p>}
      {error && <p role="alert" className="ai-error-text">{error}</p>}
    </div>
    <form className="acp-composer" onSubmit={event => { event.preventDefault(); send(); }}>
      <label><span className="sr-only">{t("aiDock.label")}</span><textarea name={`acp-prompt-${agent}`} rows={2} value={prompt} onChange={event => setPrompt(event.target.value)} placeholder={t("aiDock.placeholder")} disabled={!ready || busy}
        onCompositionStart={() => { imeEpoch.current++; ime.current = imeCompositionStarted(); }}
        onCompositionEnd={() => { ime.current = imeCompositionEnded(ime.current); const epoch = ++imeEpoch.current; window.setTimeout(() => { if (imeEpoch.current === epoch) ime.current = imeConfirmationTaskEnded(ime.current); }, 100); }}
        onBlur={() => { imeEpoch.current++; ime.current = "idle"; }}
        onKeyDown={event => { const result = handleImeEnterKeyDown(ime.current, event.key, event.shiftKey, event.nativeEvent.isComposing, event.nativeEvent.keyCode); ime.current = result.state; if (result.suppress) { event.preventDefault(); return; } if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); send(); } }}
        onKeyUp={event => { ime.current = imeEnterKeyUp(ime.current, event.key); }}
      /></label>
      <div className="acp-composer-toolbar">
        {view.model ? <label className="acp-model"><span>{t("acp.model")}</span><select aria-label={t("acp.model")} value={view.model.current} disabled={!ready || busy} onChange={event => {
          const model = view.model; if (!model) return;
          const value = event.target.value;
          void run(async () => {
            const result = await request<unknown>({ action: "set_model", connection: session?.connection, config_id: model.id, value });
            if (live.current) setView(previous => ({ ...previous, model: acpModel(result) }));
          });
        }}>{view.model.options.map(option => <option key={option.value} value={option.value}>{option.group ? `${option.group} · ` : ""}{option.name}</option>)}</select></label>
          : <span className="acp-model-unavailable">{t("acp.modelUnavailable")}</span>}
        {busy && session ? <button className="acp-send" type="button" aria-label={t("acp.stop")} title={t("acp.stop")} onClick={() => { stopping.current = true; void request({ action: "cancel", connection: session.connection }).catch(e => { stopping.current = false; setError(String(e)); }); }}><Icon name="stop" /></button>
          : <button className="acp-send" type="submit" aria-label={t("partner.send")} title={t("partner.send")} disabled={!ready || !prompt.trim()}><Icon name="send" /></button>}
      </div>
    </form>
  </div>;
}
