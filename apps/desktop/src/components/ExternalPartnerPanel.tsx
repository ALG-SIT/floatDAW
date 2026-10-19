import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { applyAcpEvents, emptyAcpView, type AcpAgent, type AcpSession } from "../acp";
import { MarkdownMessage } from "./MarkdownMessage";
import "../acp.css";
const request = <T,>(value: object): Promise<T> => invoke<T>("acp_request", { request: value });

export default function ExternalPartnerPanel({ agent, active, onBusy }: { agent: AcpAgent; active: boolean; onBusy: (busy: boolean) => void }) {
  const { t } = useI18n();
  const [session, setSession] = useState<AcpSession | null>(null);
  const [view, setView] = useState(emptyAcpView);
  const [consent, setConsent] = useState(false);
  const [busy, setBusy] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [loginInput, setLoginInput] = useState("");
  const [error, setError] = useState("");
  const live = useRef(true); const connection = useRef<string | null>(null); const operation = useRef(false); const stopping = useRef(false);
  const messages = useRef<HTMLDivElement | null>(null);
  const label = agent === "codex" ? "Codex" : "Claude Agent";
  useEffect(() => {
    live.current = true;
    return () => { live.current = false; if (connection.current) void request({ action: "disconnect", connection: connection.current }).catch(() => {}); };
  }, []);
  useEffect(() => { if (messages.current) messages.current.scrollTop = messages.current.scrollHeight; }, [view]);
  useEffect(() => {
    if (!session) return;
    let stopped = false; let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const result = await request<{ events: unknown[]; connected: boolean }>({ action: "poll", connection: session.connection });
        if (stopped) return;
        setView(previous => applyAcpEvents(previous, result.events));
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
  return <div className="acp-panel" hidden={!active}>
    <div className="acp-connection">
      <p>{t("acp.description", { agent: label })}</p>
      {!session ? <>
        <label className="acp-consent"><input name={`acp-consent-${agent}`} type="checkbox" checked={consent} onChange={event => setConsent(event.target.checked)} disabled={busy} />{t("acp.consent", { agent: label })}</label>
        <button type="button" disabled={!consent || busy} onClick={() => void run(async () => {
          const result = await request<AcpSession>({ action: "connect", agent, cloud_consent: consent });
          if (!live.current) { void request({ action: "disconnect", connection: result.connection }); return; }
          connection.current = result.connection; setView(emptyAcpView()); setSession(result);
          if (result.session_error) setError(result.session_error);
        })}>{busy ? t("acp.connecting") : t("acp.connect", { agent: label })}</button>
      </> : <>
        {view.authLabel && <p className="acp-auth-status">{view.authLabel}</p>}
        <div className="acp-actions"><span role="status">{view.connected ? t(session.session ? "acp.connected" : "acp.loginRequired") : t("acp.disconnected")}</span>
          <button type="button" disabled={busy} onClick={() => void run(async () => {
            await request({ action: "disconnect", connection: session.connection }); connection.current = null; setSession(null);
            setView(previous => ({ ...previous, connected: false, permissions: [], loginRunning: false, loginOutput: "" }));
          })}>{t("acp.disconnect")}</button>
        </div>
        <div className="acp-actions">{(session.initialize.authMethods ?? []).map(method => <button type="button" key={method.id} disabled={busy || !view.connected} onClick={() => void run(async () => {
          const result = await request<unknown>({ action: "authenticate", connection: session.connection, method_id: method.id });
          setLoginInput("");
          setView(emptyAcpView());
          setSession(previous => previous ? { ...previous, session: result, session_error: null } : previous);
        })}>{method.name}</button>)}</div>
      </>}
      {busy && <p role="status">{t("acp.working")}</p>}
      {view.overflow && <p role="alert">{t("acp.disconnected")}</p>}
      {error && <p role="alert" className="ai-error-text">{error}</p>}
    </div>
    {view.loginRunning && <form className="acp-login" onSubmit={event => {
      event.preventDefault();
      void request({ action: "login_input", connection: session?.connection, text: loginInput + "\r" }).then(() => setLoginInput("")).catch(e => setError(String(e)));
    }}>
      <pre tabIndex={0} aria-label={t("acp.loginTerminal")}>{view.loginOutput}</pre>
      <label>{t("acp.loginInput")}<input name="acp-login-input" type="password" autoComplete="off" value={loginInput} onChange={event => setLoginInput(event.target.value)} /></label>
      <button type="submit">{t("acp.loginSubmit")}</button>
    </form>}
    <div ref={messages} className="chat-messages-list acp-messages" tabIndex={0} aria-label={t("acp.conversation", { agent: label })}>
      {view.entries.map(entry => <article key={entry.id} className={`chat-message ${entry.kind === "user" ? "user" : "model"}`}>
        {entry.kind === "tool" ? <p className="acp-tool">{entry.text}</p> : <MarkdownMessage>{entry.text}</MarkdownMessage>}
      </article>)}
    </div>
    {view.permissions.map(permission => <div key={permission.id} className="acp-permission" role="group" aria-label={t("acp.permission")}>
      <strong>{t("acp.permission")}</strong><p>{permission.title}</p><pre className="acp-permission-detail">{permission.detail}</pre>
      <div className="acp-actions">{permission.options.map(option => <button key={option.id} type="button" onClick={() => {
        void request({ action: "permission", connection: session?.connection, request_id: permission.id, option_id: option.id }).then(() => setView(previous => ({ ...previous, permissions: previous.permissions.filter(p => p.id !== permission.id) }))).catch(e => setError(String(e)));
      }}>{option.name}</button>)}</div>
    </div>)}
    <form className="ai-chat-composer" onSubmit={event => {
      event.preventDefault(); if (!session || !prompt.trim()) return;
      const text = prompt;
      void run(async () => {
        setView(previous => ({ ...previous, entries: [...previous.entries, { id: crypto.randomUUID(), kind: "user", text }] })); setPrompt("");
        const result = await request<{ stopReason?: string }>({ action: "prompt", connection: session.connection, text });
        if (result.stopReason !== "end_turn") setError(t("acp.stopped", { reason: result.stopReason ?? "unknown" }));
      });
    }}>
      <label><span className="sr-only">{t("aiDock.label")}</span><textarea name={`acp-prompt-${agent}`} rows={3} value={prompt} onChange={event => setPrompt(event.target.value)} placeholder={t("aiDock.placeholder")} disabled={busy} /></label>
      <div className="acp-actions"><span>{t("acp.projectScope")}</span>
        {busy && session ? <button type="button" onClick={() => { stopping.current = true; void request({ action: "cancel", connection: session.connection }).catch(e => { stopping.current = false; setError(String(e)); }); }}>{t("acp.stop")}</button>
          : <button type="submit" disabled={!session?.session || !view.connected || !prompt.trim()}>{t("partner.send")}</button>}
      </div>
    </form>
  </div>;
}
