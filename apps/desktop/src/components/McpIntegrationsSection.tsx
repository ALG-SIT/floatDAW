import { SettingsGroup, SettingsRow } from "./settings/SettingsRow";
import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { buildHttpMcpDescriptor, buildStdioMcpConfig } from "../mcpConfig";

interface HttpGrant {
  id: string;
  label: string;
}

interface ApprovedHttpGrant {
  grant: HttpGrant;
  token: string;
}

interface McpEndpointInfo {
  url: string | null;
  executable_path: string | null;
  project_path: string | null;
}

/** Settings section for external MCP/HTTP clients: endpoint, connection snippets and bearer-token grants. */
export function McpIntegrationsSection() {
  const { t } = useI18n();
  const [grants, setGrants] = useState<HttpGrant[]>([]);
  const [newToken, setNewToken] = useState<string | null>(null);
  const [info, setInfo] = useState<McpEndpointInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refreshGrants = useCallback(async () => {
    setGrants(await invoke<HttpGrant[]>("list_http_grants"));
  }, []);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const endpoint = await invoke<McpEndpointInfo>("mcp_endpoint_info");
        if (!cancelled) setInfo(endpoint);
      } catch (err) {
        console.error("Failed to fetch MCP endpoint info:", err);
        if (!cancelled) setError(String(err));
      }
      try {
        const list = await invoke<HttpGrant[]>("list_http_grants");
        if (!cancelled) setGrants(list);
      } catch (err) {
        if (!cancelled) setError(String(err));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const run = async (action: () => Promise<void>) => {
    setError(null);
    try {
      await action();
    } catch (err) {
      setError(String(err));
    }
  };

  // `project_path` is null until a project is loaded; the backend refuses grant changes in that state.
  const noProject = info !== null && info.project_path === null;
  const mcpUrl = info?.url ?? null;
  const httpDescriptor = useMemo(() => buildHttpMcpDescriptor(mcpUrl, newToken), [mcpUrl, newToken]);
  const stdioConfig = useMemo(
    () => buildStdioMcpConfig(info?.executable_path ?? null, info?.project_path ?? null),
    [info],
  );
  const copy = (text: string) => void navigator.clipboard?.writeText(text);

  return (
    <div className="settings-section http-grants mcp-integrations" id="settings-integrations-panel" role="tabpanel" aria-labelledby="settings-tab-integrations">
      <SettingsGroup>
        <SettingsRow label={t("mcp.title")} description={t("http.grantsCount", { count: grants.length })}>
        <button
          disabled={noProject}
          onClick={() =>
            void run(async () => {
              const approved = await invoke<ApprovedHttpGrant>("approve_http_grant", {
                label: t("mcp.clientLabel"),
              });
              setNewToken(approved.token);
              await refreshGrants();
            })
          }
        >
          {t("http.btnApprove")}
        </button>
        </SettingsRow>
        <SettingsRow label={t("mcp.endpoint")}>
          <code>{mcpUrl ?? t("mcp.notBound")}</code>
        </SettingsRow>
      </SettingsGroup>

      {noProject && <div className="notice" role="note">{t("mcp.needsProject")}</div>}

      {error && <div className="notice error" role="alert">{error}</div>}

      {newToken && (
        <div className="notice mcp-token">
          <div>
            <strong>{t("http.newTokenTitle")}</strong>
            <code>{newToken}</code>
          </div>
          <button className="secondary" onClick={() => copy(newToken)}>{t("mcp.copy")}</button>
        </div>
      )}

      {mcpUrl && <SettingsGroup>
        <SettingsRow label={t("mcp.httpDescriptor")}>
          <div className="settings-mcp-snippet">
            <pre>{httpDescriptor}</pre>
            <button className="secondary" onClick={() => copy(httpDescriptor)}>{t("mcp.copy")}</button>
          </div>
        </SettingsRow>
        <SettingsRow label={t("mcp.stdioConfig")}>
          <div className="settings-mcp-snippet">
            <pre>{stdioConfig}</pre>
            <button className="secondary" onClick={() => copy(stdioConfig)}>{t("mcp.copy")}</button>
          </div>
        </SettingsRow>
      </SettingsGroup>}

      {grants.length > 0 && <SettingsGroup>
        {grants.map((grant) => (
          <SettingsRow key={grant.id} label={grant.label}>
            <button
              className="secondary"
              disabled={noProject}
              onClick={() =>
                void run(async () => {
                  await invoke("revoke_http_grant", { grantId: grant.id });
                  await refreshGrants();
                })
              }
            >
              {t("http.btnRevoke")}
            </button>
          </SettingsRow>
        ))}
      </SettingsGroup>}
    </div>
  );
}
