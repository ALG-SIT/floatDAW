import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ACP_AGENTS, acpAgentLabel, type AcpAgent } from "../../acp";
import { useI18n } from "../../i18n";
import "./acp-settings.css";

type Adapter = {
  source: "managed" | "external" | "unsupported";
  default_version?: string | null;
  active_version?: string | null;
  installed_version?: string | null;
  update_version?: string | null;
};
type Usage = {
  context: { used: number; size: number } | null;
  quota_supported: boolean;
  quota_refresh_supported: boolean;
  meters: { pool: string; label: string; used_percent: number | null; resets_at: string | null; resets_at_unix_seconds: number | null }[];
};
type Versions = Partial<Record<AcpAgent, Adapter | "error">>;

function readAcp<T>(action: string, agent: AcpAgent, version?: string) {
  return invoke<T>("acp_request", { request: { action, agent, ...(version ? { version } : {}) } });
}

// Unmounting on disconnect cancels all future reads and discards late replies.
function ConnectedUsage({ agent }: { agent: AcpAgent }) {
  const { t, language } = useI18n();
  const [usage, setUsage] = useState<Usage | null>();
  const [refresh, setRefresh] = useState(0);
  const [refreshing, setRefreshing] = useState(true);
  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    const read = async (requestQuota: boolean) => {
      if (requestQuota) setRefreshing(true);
      try {
        const report = await readAcp<Usage | null>(requestQuota ? "usage_refresh" : "usage", agent);
        if (live) setUsage(report);
      } catch {
        if (live) setUsage(null);
      } finally {
        if (live) {
          setRefreshing(false);
          // Only the first/manual request can reach the provider; polling reads local observations.
          timer = setTimeout(() => void read(false), 1500);
        }
      }
    };
    void read(true);
    return () => { live = false; clearTimeout(timer); };
  }, [agent, refresh]);
  if (!usage) return null;
  const number = new Intl.NumberFormat(language, { maximumFractionDigits: 1 });
  const date = new Intl.DateTimeFormat(language, { dateStyle: "medium", timeStyle: "short" });
  const resetTimeOf = (meter: Usage["meters"][number]) => meter.resets_at ? Date.parse(meter.resets_at)
    : meter.resets_at_unix_seconds != null ? meter.resets_at_unix_seconds * 1000 : NaN;
  const meters = usage.meters.filter(meter => {
    const resetTime = resetTimeOf(meter);
    return !Number.isFinite(resetTime) || resetTime > Date.now();
  });
  return <div className="aiP-acp-usage" data-testid={`acp-usage-${agent}`}>
    {meters.map((meter, index) => {
      const windowLabel = meter.label === "PT5H" ? t("acpSettings.fiveHour") : meter.label === "P7D" ? t("acpSettings.weekly") : meter.label;
      const label = `${meter.pool} · ${windowLabel}`;
      const expires = resetTimeOf(meter);
      return <div className="aiP-acp-meter" key={`${label}-${index}`}>
        <small>{label}</small>
        {meter.used_percent != null && <>
          <progress aria-label={label} max={100} value={Math.min(100, meter.used_percent)} />
          <small>{t("acpSettings.used", { percent: number.format(meter.used_percent) })}</small>
        </>}
        {Number.isFinite(expires) && <time dateTime={new Date(expires).toISOString()}>{t("acpSettings.resets", { time: date.format(expires) })}</time>}
      </div>;
    })}
    {(usage.context || !meters.length || usage.quota_refresh_supported) && <div className="aiP-acp-quota-head">
      <div className="aiP-acp-usage-summary">
        {usage.context && <small>{t("acpSettings.context", { used: number.format(usage.context.used), size: number.format(usage.context.size) })}</small>}
        {!meters.length && <small>{t(usage.quota_supported ? "acpSettings.noQuotaData" : "acpSettings.quotaUnsupported")}</small>}
      </div>
      {usage.quota_refresh_supported && <button type="button" className="secondary" disabled={refreshing} onClick={() => setRefresh(n => n + 1)}>{t("acpSettings.refreshUsage")}</button>}
    </div>}
  </div>;
}

export function AcpSettingsSection({ agents, onConnectAgent }: { agents?: Partial<Record<AcpAgent, boolean>>; onConnectAgent?: (agent: AcpAgent) => void }) {
  const { t } = useI18n();
  const [versions, setVersions] = useState<Versions>({});
  const [check, setCheck] = useState(0);
  const [checking, setChecking] = useState(true);
  const [pending, setPending] = useState<{ agent: AcpAgent; current: string; version: string }>();
  const [installing, setInstalling] = useState(false);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (installing) return;
    let live = true;
    setChecking(true);
    void Promise.all(ACP_AGENTS.map(async agent => {
      let status: Adapter | "error";
      try { status = await readAcp<Adapter>("adapter_status", agent); }
      catch { status = "error"; }
      if (live) setVersions(previous => ({ ...previous, [agent]: status }));
    })).then(() => { if (live) setChecking(false); });
    return () => { live = false; };
  }, [agents, check, installing]);
  const install = async () => {
    if (!pending || installing) return;
    setInstalling(true);
    setFailed(false);
    try {
      const result = await readAcp<Adapter>("update_adapter", pending.agent, pending.version);
      setVersions(previous => ({ ...previous, [pending.agent]: result }));
      setPending(undefined);
    } catch { setFailed(true); }
    finally { setInstalling(false); }
  };
  return <section id="aiP-acp" aria-labelledby="aiP-acp-title">
    <div className="aiP-acp-heading"><h3 id="aiP-acp-title">{t("acpSettings.title")}</h3>
      <button type="button" className="secondary" disabled={checking || installing} onClick={() => setCheck(n => n + 1)}>{t(checking ? "acpSettings.checking" : "acpSettings.check")}</button>
    </div>
    <ul className="aiP-acp-list" role="list">
      {ACP_AGENTS.map(agent => {
        const connected = agents?.[agent] === true;
        const name = acpAgentLabel(agent);
        const status = versions[agent];
        const managed = status && status !== "error" && status.source === "managed" ? status : undefined;
        const pendingVersion = managed?.installed_version && managed.active_version && managed.installed_version !== managed.active_version;
        const versionDetail = !status ? undefined : status === "error" ? t("acpSettings.checkFailed") : [
          status.active_version && t("acpSettings.running", { version: status.active_version }),
          status.installed_version && status.active_version !== status.installed_version && t("acpSettings.installed", { version: status.installed_version }),
          !status.active_version && !status.installed_version && status.default_version && t("acpSettings.default", { version: status.default_version }),
          status.source === "external" && t("acpSettings.external"),
          status.source === "unsupported" && t("acpSettings.platformUnsupported"),
        ].filter(Boolean).join(" · ");
        return <li className="aiP-acp-entry" key={agent}>
          <div className="aiP-acp-row">
            <div className="aiP-acp-name">
              <strong>{name}</strong>
              <small className={`aiP-status${connected ? " ok" : ""}`}>{t(connected ? "acp.connected" : "aiP.notConnected")}</small>
            </div>
            <div className="aiP-acp-actions">
              {versionDetail && <small>{versionDetail}</small>}
              {pendingVersion && <small className="aiP-status" role="status">{t("acpSettings.nextConnection")}</small>}
              {!connected && onConnectAgent && <button type="button" className="secondary" onClick={() => onConnectAgent(agent)}>{t("acp.connect", { agent: name })}</button>}
              {managed?.update_version && <button type="button" className="secondary" disabled={checking || installing}
                aria-label={t("acpSettings.updateAgent", { agent: name })}
                onClick={() => { if (managed.update_version) { setFailed(false); setPending({ agent, current: managed.installed_version || managed.default_version || managed.active_version || "", version: managed.update_version }); } }}>
                {t("acpSettings.update")}</button>}
            </div>
          </div>
          {connected && <ConnectedUsage agent={agent} />}
        </li>;
      })}
    </ul>
    <small className="aiP-acp-note">{t("acpSettings.managedOnly")}</small>
    {pending && <div className="aiP-overlay" onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); if (!installing) setPending(undefined); } }}>
      <div className="aiP-compatible" role="dialog" aria-modal="true" aria-labelledby="aiP-acp-confirm">
        <h3 id="aiP-acp-confirm">{t("acpSettings.updateAgent", { agent: acpAgentLabel(pending.agent) })}</h3>
        <p>{pending.current ? `${pending.current} → ${pending.version}` : pending.version}</p>
        <p>{t("acpSettings.updateExplanation")}</p>
        {failed && <small role="alert">{t("acpSettings.updateFailed")}</small>}
        <div className="aiP-actions">
          <button type="button" className="secondary" autoFocus disabled={installing} onClick={() => setPending(undefined)}>{t("partner.cancel")}</button>
          <button type="button" disabled={installing} onClick={() => void install()}>{t(installing ? "acpSettings.installing" : "acpSettings.install")}</button>
        </div>
      </div>
    </div>}
  </section>;
}
