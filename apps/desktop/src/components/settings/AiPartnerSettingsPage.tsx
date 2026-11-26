import { useEffect, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ACP_AGENTS, acpAgentLabel, type AcpAgent } from "../../acp";
import { useI18n } from "../../i18n";
import { aiServices, compatibleDetails, listModels, providerKey, sameProvider, serviceConnected, type AiService, type CredentialSource, type PartnerAiSettings, type SetupTarget } from "../../partnerProviders";
import type { CompatibleAiProvider, NamedAiConnection } from "../../types";
import { ChatgptPlanSettings } from "../ChatgptPlanSettings";
import PartnerMemorySettings from "../PartnerMemorySettings";
import "./ai-partner-settings.css";

export function AiSettingsRow({ name, detail, children, color = "#556580" }: { name: string; detail?: ReactNode; children?: ReactNode; color?: string }) {
  return <div className="aiP-sr"><span className="aiP-logo" aria-hidden="true" style={{ background: color }}>{name.slice(0, 1)}</span><div className="aiP-tx"><strong>{name}</strong>{detail && <small>{detail}</small>}</div>{children}</div>;
}

function KeyRow({ service, initial, label, onConnectionChange }: { service?: AiService; initial?: boolean; label: string; onConnectionChange?: () => void }) {
  const { t } = useI18n();
  const [open, setOpen] = useState(Boolean(initial));
  const [source, setSource] = useState<CredentialSource>();
  const [secret, setSecret] = useState("");
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{ error: boolean; text: string }>();
  const provider = service?.id;
  const check = () => invoke<CredentialSource>(provider ? "ai_secret_source" : "jev_secret_source", provider ? { provider } : {});
  useEffect(() => { let active = true; void check().then(result => { if (active) setSource(result); }).catch(() => {}); return () => { active = false; }; }, [provider]);
  const change = async (remove: boolean) => {
    setBusy(true); setFeedback(undefined);
    try {
      const command = `${remove ? "delete" : "save"}_${provider ? "ai" : "jev"}_secret`;
      await invoke(command, { ...(provider ? { provider } : {}), ...(remove ? {} : { secret: secret.trim(), sessionOnly: false }) });
      onConnectionChange?.();
      setSource(await check()); setSecret("");
      setFeedback({ error: false, text: t(remove ? "aiSettings.secretDeleted" : "aiSettings.secretSaved") });
      if (!remove) setOpen(false);
    } catch { setFeedback({ error: true, text: t("chatgptPlan.error") }); }
    finally { setBusy(false); }
  };
  return <div className={`aiP-entry${open ? " is-open" : ""}`}>
    <AiSettingsRow name={label} detail={source === "keychain" ? t("aiP.keychain") : t("aiSettings.apiKey")} color={provider === "anthropic" ? "#a95539" : provider === "gemini" ? "#4967af" : "#343439"}>
      {source && <small className={source === "missing" ? "aiP-status" : "aiP-status ok"}>{t(source === "missing" ? "aiP.notConnected" : "acp.connected")}</small>}
      <button type="button" className="secondary" aria-expanded={open} disabled={busy} onClick={() => { setOpen(!open); setSecret(""); }}>{t(open ? "error.dismiss" : source && source !== "missing" ? "aiP.change" : "aiP.register")}</button>
    </AiSettingsRow>
    {open && <form className="aiP-sr aiP-sub" onSubmit={event => { event.preventDefault(); if (!busy && secret.trim()) void change(false); }}>
      <input type="password" autoComplete="off" aria-label={`${label} ${t("aiSettings.apiKey")}`} value={secret} onChange={event => setSecret(event.target.value)} />
      <button type="submit" disabled={busy || !secret.trim()}>{t("aiSettings.registerSecret")}</button>
      {(source === "keychain" || source === "session") && <button type="button" className="secondary" disabled={busy} onClick={() => void change(true)}>{t("aiSettings.deleteSecret")}</button>}
    </form>}
    {feedback && <small className="aiP-feedback" role={feedback.error ? "alert" : "status"}>{feedback.text}</small>}
  </div>;
}

function LocalRow({ service, initial, onSave }: { service: AiService; initial: boolean; onSave: (endpoint: string) => Promise<boolean> }) {
  const { t } = useI18n();
  const [open, setOpen] = useState(initial);
  const [endpoint, setEndpoint] = useState(service.endpoint ?? "");
  const [connected, setConnected] = useState<boolean>();
  const [error, setError] = useState(false);
  const [busy, setBusy] = useState(false);
  useEffect(() => { let live = true; void serviceConnected(service).then(result => { if (live) setConnected(result); }); return () => { live = false; }; }, [service.endpoint, service.id]);
  return <div className={`aiP-entry${open ? " is-open" : ""}`}>
    <AiSettingsRow name={service.name} detail={`${t("partF.local")} · ${service.endpoint ?? ""}`} color={service.id === "lm_studio" ? "#5a4fcf" : "#444"}>
      {connected !== undefined && <small className={`aiP-status${connected ? " ok" : ""}`}>{t(connected ? "acp.connected" : "aiP.notConnected")}</small>}
      <button type="button" className="secondary" aria-expanded={open} onClick={() => { setOpen(!open); setEndpoint(service.endpoint ?? ""); }}>{t(open ? "error.dismiss" : "aiP.change")}</button>
    </AiSettingsRow>
    {open && <form className="aiP-sr aiP-sub" onSubmit={async event => {
      event.preventDefault(); if (busy || !endpoint.trim()) return;
      setBusy(true); setError(false);
      try {
        await listModels({ ...service, endpoint: endpoint.trim() }, { retryCredential: true });
        if (await onSave(endpoint.trim())) setOpen(false); else setError(true);
      } catch { setError(true); } finally { setBusy(false); }
    }}>
      <input type="url" value={endpoint} aria-label={t("aiSettings.endpoint")} onChange={event => setEndpoint(event.target.value)} />
      <button type="submit" disabled={busy || !endpoint.trim()}>{t("aiP.save")}</button>
    </form>}
    {error && <small role="alert" className="aiP-feedback">{t("aiP.connectionFailed")}</small>}
  </div>;
}

function CompatibleRow({ service, onEdit }: { service: AiService; onEdit: () => void }) {
  const { t } = useI18n();
  const [connected, setConnected] = useState<boolean>();
  useEffect(() => { let current = true; void serviceConnected(service).then(result => { if (current) setConnected(result); }); return () => { current = false; }; }, [service.id, service.endpoint]);
  return <div className="aiP-entry"><AiSettingsRow name={service.name} detail={`${t(service.method)} · ${service.endpoint}`} color="#2f6b5a">
    {connected !== undefined && <small className={`aiP-status${connected ? " ok" : ""}`}>{t(connected ? "acp.connected" : "aiP.notConnected")}</small>}
    <button type="button" className="secondary" onClick={onEdit}>{t("aiP.change")}</button>
  </AiSettingsRow></div>;
}

function CompatibleForm({ editing, onClose, onSave, onDelete }: { editing: NamedAiConnection | null; onClose: () => void; onSave: (connection: NamedAiConnection) => Promise<boolean>; onDelete: (connection: NamedAiConnection) => Promise<boolean> }) {
  const { t } = useI18n();
  const [id] = useState(() => editing ? compatibleDetails(editing.provider).id : crypto.randomUUID());
  const [anthropic, setAnthropic] = useState(Boolean(editing && "anthropic_compatible" in editing.provider));
  const [name, setName] = useState(editing?.name ?? "");
  const [endpoint, setEndpoint] = useState(editing ? compatibleDetails(editing.provider).endpoint : "");
  const [secret, setSecret] = useState("");
  const [tested, setTested] = useState<number>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const provider: CompatibleAiProvider = anthropic ? { anthropic_compatible: { id, endpoint: endpoint.trim() } } : { open_ai_compatible: { id, endpoint: endpoint.trim() } };
  const reset = () => { setTested(undefined); setError(false); };
  const valid = Boolean(name.trim() && endpoint.trim());
  const test = async () => {
    reset(); setBusy(true);
    try {
      const models = await listModels({ id: provider, name, endpoint: endpoint.trim(), method: anthropic ? "aiP.anthCompat" : "aiP.openCompat" }, { testSecret: secret.trim() || undefined, retryCredential: true });
      setTested(models.length);
    } catch { setError(true); } finally { setBusy(false); }
  };
  const [cleanupFailed, setCleanupFailed] = useState(false);
  const deleteOldKey = async (connection: NamedAiConnection) => {
    setCleanupFailed(false);
    try {
      await invoke("delete_ai_secret", { provider: connection.provider });
      return true;
    } catch {
      setCleanupFailed(true);
      return false;
    }
  };
  const save = async () => {
    setBusy(true); setError(false);
    const changedKey = Boolean(secret.trim());
    const same = sameProvider(provider, editing?.provider);
    try {
      if (editing && !same && !await deleteOldKey(editing)) return;
      if (changedKey) await invoke("save_ai_secret", { provider, secret: secret.trim(), sessionOnly: false });
      if (!await onSave({ name: name.trim(), provider })) {
        if (changedKey && !same) await invoke("delete_ai_secret", { provider });
        setError(true); return;
      }
      onClose();
    } catch { setError(true); } finally { setBusy(false); }
  };
  return <div className="aiP-overlay" onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); if (!busy) onClose(); } }}>
    <form className="aiP-compatible" role="dialog" aria-label={t(editing ? "aiP.change" : "aiP.addCompatible")} onSubmit={event => { event.preventDefault(); if (!busy && valid && tested) void save(); }}>
      <h3>{t(editing ? "aiP.change" : "aiP.addCompatible")}</h3>
      <div className="aiP-format"><button type="button" className="secondary" aria-pressed={!anthropic} disabled={busy} onClick={() => { setAnthropic(false); reset(); }}>{t("aiP.openCompat")}</button><button type="button" className="secondary" aria-pressed={anthropic} disabled={busy} onClick={() => { setAnthropic(true); reset(); }}>{t("aiP.anthCompat")}</button></div>
      <label>{t("aiP.name")}<input autoFocus disabled={busy} value={name} onChange={event => setName(event.target.value)} /></label>
      <label>{t("aiP.baseUrl")}<input type="url" disabled={busy} value={endpoint} placeholder={anthropic ? "http://127.0.0.1:8080/v1" : "http://127.0.0.1:8000/v1"} onChange={event => { setEndpoint(event.target.value); reset(); }} /><small>{t("aiP.baseHelp", { path: anthropic ? "/messages" : "/chat/completions" })}</small></label>
      <label>{t("aiP.optionalKey")}<input type="password" autoComplete="off" disabled={busy} value={secret} onChange={event => { setSecret(event.target.value); reset(); }} /></label>
      {tested !== undefined && <small role="status">{t("aiSettings.modelsLoaded", { count: tested })}</small>}
      {error && <small role="alert">{t("aiP.connectionFailed")}</small>}
      {cleanupFailed && editing && <small role="alert">{t("settings.applyFailed", { message: `${t("aiSettings.deleteSecret")} · ${editing.name}` })}</small>}
      <div className="aiP-actions">
        {editing && <button type="button" className="secondary" disabled={busy} onClick={async () => { setBusy(true); setError(false); try { if (!await deleteOldKey(editing)) return; if (await onDelete(editing)) onClose(); else setError(true); } catch { setError(true); } finally { setBusy(false); } }}>{t("aiP.remove")}</button>}
        <button type="button" className="secondary" disabled={busy || !valid} onClick={() => void test()}>{t("aiSettings.testConnection")}</button>
        <button type="button" className="secondary" disabled={busy} onClick={onClose}>{t("partner.cancel")}</button>
        <button type="submit" disabled={busy || !valid || !tested}>{t(editing ? "aiP.save" : "aiP.add")}</button>
      </div>
    </form>
  </div>;
}

export function AiPartnerSettingsPage({ ai, initial, onSave, onConnectionChange, agents, onConnectAgent }: { ai: PartnerAiSettings; initial?: SetupTarget; onSave: (next: PartnerAiSettings) => Promise<boolean>; onConnectionChange?: () => void; agents?: Partial<Record<AcpAgent, boolean>>; onConnectAgent?: (agent: AcpAgent) => void }) {
  const { t } = useI18n();
  const [editor, setEditor] = useState<NamedAiConnection | null | undefined>(initial === "compatible" ? null : undefined);
  const services = aiServices(ai);
  useEffect(() => { if (initial === "acp") document.getElementById("aiP-acp")?.scrollIntoView?.({ block: "nearest" }); }, [initial]);
  return <div className="aiP-settings settings-section" id="settings-ai-panel" role="tabpanel">
    <section><h3>{t("aiP.account")}</h3><div className="aiP-group"><ChatgptPlanSettings onConnectionChange={onConnectionChange} /></div></section>
    <section><h3>{t("aiP.api")}</h3><div className="aiP-group">
      {services.slice(1).map(service => {
        const id = service.id;
        if (id === "ollama" || id === "lm_studio") return <LocalRow key={id} service={service} initial={initial === id} onSave={async endpoint => Boolean(await onSave({ ...ai, local_endpoints: { ...ai.local_endpoints, [id]: endpoint } }))} />;
        if (typeof id === "string") return <KeyRow key={id} service={service} initial={initial === id} label={service.name} onConnectionChange={onConnectionChange} />;
        const connection = ai.connections?.find(c => sameProvider(c.provider, id));
        if (!connection) return null;
        return <CompatibleRow key={providerKey(id)} service={service} onEdit={() => setEditor(connection)} />;
      })}
      <button type="button" className="aiP-add" onClick={() => setEditor(null)}>＋ {t("aiP.addCompatible")}</button>
    </div></section>
    <section id="aiP-acp"><h3>{t("aiP.external")}</h3><div className="aiP-group">
      {ACP_AGENTS.map(agent => <div key={agent} className="aiP-entry"><AiSettingsRow name={acpAgentLabel(agent)} detail={t("acp.description", { agent: acpAgentLabel(agent) })} color={agent === "claude" ? "#a95539" : "#444"}>
        {agents?.[agent] ? <small className="aiP-status ok">{t("acp.connected")}</small> : onConnectAgent && <button type="button" className="secondary" onClick={() => onConnectAgent(agent)}>{t("acp.connect", { agent: acpAgentLabel(agent) })}</button>}
      </AiSettingsRow></div>)}
    </div></section>
    <section><h3>{t("aiP.behavior")}</h3><div className="aiP-group">
      <AiSettingsRow name={t("aiSettings.jevRoutingTitle")} detail={t("aiSettings.jevRoutingBody")}>
        <input type="checkbox" aria-label={t("aiSettings.jevRoutingTitle")} checked={ai.jev_enabled} onChange={event => void onSave({ ...ai, jev_enabled: event.target.checked })} />
      </AiSettingsRow>
      {ai.jev_enabled && <KeyRow label="Jev" />}
      <PartnerMemorySettings />
    </div></section>
    {editor !== undefined && <CompatibleForm editing={editor} onClose={() => setEditor(undefined)} onSave={async connection => {
      const connections = [...(ai.connections ?? [])];
      const i = editor ? connections.findIndex(c => sameProvider(c.provider, editor.provider)) : -1;
      if (i < 0) connections.push(connection); else connections[i] = connection;
      return Boolean(await onSave({ ...ai, connections }));
    }} onDelete={async connection => {
      if (!await onSave({ ...ai, connections: ai.connections?.filter(c => !sameProvider(c.provider, connection.provider)) })) return false;
      return true;
    }} />}
  </div>;
}
