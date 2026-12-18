import { ChevronRight } from "lucide-react";
import { useContext } from "react";
import { SettingsFilter, SettingsGroup, SettingsRow, matchesSettings } from "./settings/SettingsRow";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import type {
  AppSettings,
  PluginBackendKind,
  PluginCatalogEntry,
  PluginCatalogSnapshot,
  PluginRole,
  PluginScanStatus,
  PluginSettings,
} from "../types";
import { PluginScanNotice } from "./PluginScanNotice";
import { Icon } from "./Icon";
import { CloseButton } from "./CloseButton";

export interface PluginsSettingsSectionProps {
  settings?: AppSettings;
  onInsertPlugin?: (plugin: PluginCatalogEntry) => void;
  onPluginCatalogChange?: (catalog: PluginCatalogSnapshot) => void;
  onPluginScanStarted?: () => void;
  pollIntervalMs?: number;
}

const DEFAULT_PREFERENCES: PluginSettings = {
  vst3_paths: [],
  clap_paths: [],
  disabled: [],
};

function isPluginScanRunning(status: PluginScanStatus): boolean {
  return status.phase === "scanning" || status.worker_running === true;
}

export function PluginsSettingsSection({
  settings,
  onInsertPlugin,
  onPluginCatalogChange,
  onPluginScanStarted,
  pollIntervalMs = 800,
}: PluginsSettingsSectionProps) {
  const { t, th, isAdvanced } = useI18n();

  const [catalog, setCatalog] = useState<PluginCatalogSnapshot | null>(null);
  const [loading, setLoading] = useState(true);
  const [preferences, setPreferences] = useState<PluginSettings>(
    settings?.plugins ?? DEFAULT_PREFERENCES,
  );
  const [searchQuery, setSearchQuery] = useState("");
  const [formatFilter, setFormatFilter] = useState<"all" | PluginBackendKind>("all");
  const [roleFilter, setRoleFilter] = useState<"all" | PluginRole>("all");
  const [newVst3Path, setNewVst3Path] = useState("");
  const [newClapPath, setNewClapPath] = useState("");
  const [actionError, setActionError] = useState<string | null>(null);
  const [isScanning, setIsScanning] = useState(false);

  useEffect(() => {
    if (catalog) onPluginCatalogChange?.(catalog);
  }, [catalog, onPluginCatalogChange]);

  const activeRef = useRef(true);
  const revisionRef = useRef<number | undefined>(undefined);
  const pollTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearTimer = useCallback(() => {
    if (pollTimerRef.current !== null) {
      clearTimeout(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  // Fetch catalog snapshot
  const loadCatalog = useCallback(async () => {
    try {
      const snapshot = await invoke<PluginCatalogSnapshot>("get_plugin_catalog");
      if (!activeRef.current) return;
      revisionRef.current = snapshot.status.catalog_revision;
      setCatalog(snapshot);
      if (isPluginScanRunning(snapshot.status)) {
        setIsScanning(true);
      } else {
        setIsScanning(false);
      }
    } catch (err) {
      if (!activeRef.current) return;
      setActionError(err instanceof Error ? err.message : String(err));
    } finally {
      if (activeRef.current) setLoading(false);
    }
  }, []);

  // Fetch current preferences from settings or dedicated call
  const loadPreferences = useCallback(async () => {
    try {
      const loaded = await invoke<AppSettings>("get_app_settings");
      if (activeRef.current && loaded.plugins) {
        setPreferences(loaded.plugins);
      }
    } catch {
      // Fallback to existing preferences
    }
  }, []);

  // Initial load
  useEffect(() => {
    activeRef.current = true;
    void loadCatalog();
    void loadPreferences();

    return () => {
      activeRef.current = false;
      clearTimer();
    };
  }, [loadCatalog, loadPreferences, clearTimer]);

  // Polling for background scan
  useEffect(() => {
    if (!isScanning) {
      clearTimer();
      return;
    }

    let pollMounted = true;

    const poll = async () => {
      try {
        const status = await invoke<PluginScanStatus>("get_plugin_scan_status");
        if (!pollMounted || !activeRef.current) return;

        if (status.catalog_revision !== revisionRef.current) {
          await loadCatalog();
          if (!pollMounted || !activeRef.current) return;
        } else {
          setCatalog((prev) => (prev ? { ...prev, status } : null));
        }

        if (isPluginScanRunning(status)) {
          pollTimerRef.current = setTimeout(() => {
            void poll();
          }, pollIntervalMs);
        } else {
          // Scan finished, reload entire catalog
          setIsScanning(false);
          void loadCatalog();
        }
      } catch (err) {
        if (pollMounted && activeRef.current) {
          setIsScanning(false);
          setActionError(err instanceof Error ? err.message : String(err));
        }
      }
    };

    pollTimerRef.current = setTimeout(() => {
      void poll();
    }, pollIntervalMs);

    return () => {
      pollMounted = false;
      clearTimer();
    };
  }, [isScanning, pollIntervalMs, clearTimer, loadCatalog]);

  // Start background scan
  const handleStartScan = useCallback(async () => {
    setActionError(null);
    setIsScanning(true);
    try {
      const status = await invoke<PluginScanStatus>("start_plugin_scan");
      if (!activeRef.current) return;
      onPluginScanStarted?.();
      if (status && typeof status === "object" && "phase" in status) {
        setCatalog((prev) => (prev ? { ...prev, status } : null));
      }
    } catch (err) {
      if (activeRef.current) {
        setIsScanning(false);
        setActionError(t("plugins.statusFailed", { message: String(err) }));
      }
    }
  }, [onPluginScanStarted, t]);

  // Save updated preferences via dedicated command and update local catalog enablement
  const savePreferences = useCallback(
    async (next: PluginSettings) => {
      setPreferences(next);
      setActionError(null);
      try {
        await invoke("set_plugin_preferences", { preferences: next });
        // Update enablement in catalog
        setCatalog((prev) => {
          if (!prev) return null;
          return {
            ...prev,
            plugins: prev.plugins.map((entry) => ({
              ...entry,
              enabled: entry.available && !next.disabled.includes(entry.id),
            })),
          };
        });
      } catch (err) {
        setActionError(err instanceof Error ? err.message : String(err));
      }
    },
    [],
  );

  // Toggle individual plugin enablement
  const handleToggleEnable = useCallback(
    (pluginId: string, currentEnabled: boolean) => {
      const nextDisabled = currentEnabled
        ? Array.from(new Set([...preferences.disabled, pluginId]))
        : preferences.disabled.filter((id) => id !== pluginId);

      const nextPreferences: PluginSettings = {
        ...preferences,
        disabled: nextDisabled,
      };

      void savePreferences(nextPreferences);
    },
    [preferences, savePreferences],
  );

  // Search paths management
  const handleAddPath = useCallback(
    (kind: "vst3" | "clap") => {
      const targetPath = (kind === "vst3" ? newVst3Path : newClapPath).trim();
      if (!targetPath) return;

      const field = kind === "vst3" ? "vst3_paths" : "clap_paths";
      if (preferences[field].includes(targetPath)) return;

      const nextPreferences: PluginSettings = {
        ...preferences,
        [field]: [...preferences[field], targetPath],
      };

      if (kind === "vst3") setNewVst3Path("");
      else setNewClapPath("");

      void savePreferences(nextPreferences);
    },
    [newVst3Path, newClapPath, preferences, savePreferences],
  );

  const handleRemovePath = useCallback(
    (kind: "vst3" | "clap", index: number) => {
      const field = kind === "vst3" ? "vst3_paths" : "clap_paths";
      const nextList = [...preferences[field]];
      nextList.splice(index, 1);

      const nextPreferences: PluginSettings = {
        ...preferences,
        [field]: nextList,
      };

      void savePreferences(nextPreferences);
    },
    [preferences, savePreferences],
  );

  // Filtered plugins list
  const filteredPlugins = useMemo(() => {
    if (!catalog?.plugins) return [];
    const q = searchQuery.trim().toLowerCase();

    return catalog.plugins.filter((p) => {
      if (q) {
        const matchesQuery =
          p.name.toLowerCase().includes(q) ||
          p.id.toLowerCase().includes(q) ||
          (p.bundle_path && p.bundle_path.toLowerCase().includes(q));
        if (!matchesQuery) return false;
      }
      if (formatFilter !== "all" && p.backend !== formatFilter) return false;
      if (roleFilter !== "all" && p.role !== roleFilter) return false;
      return true;
    });
  }, [catalog?.plugins, searchQuery, formatFilter, roleFilter]);

  const scanStatus = catalog?.status;
  const query = useContext(SettingsFilter);
  const pathsMatch = matchesSettings(query, t("plugins.vst3Paths"), t("plugins.clapPaths"));

  return (
    <div className="settings-section plugins-settings-section" role="tabpanel" id="settings-plugins-panel" aria-labelledby="settings-tab-plugins">
      {actionError && (
        <div className="plugins-banner danger" role="alert">
          <Icon name="alert" />
          <span>{actionError}</span>
          <CloseButton size="sm" className="notice-dismiss" label={t("plugins.dismissError")} onClick={() => setActionError(null)} />
        </div>
      )}

      <PluginScanNotice status={scanStatus ?? null} />
      {/* Top action / scan status bar */}
      <SettingsGroup>
        <SettingsRow label={t("plugins.scan")} description={scanStatus?.phase === "ready" ? t("plugins.statusReady", { count: scanStatus.discovered }) : undefined}>
          {scanStatus && isPluginScanRunning(scanStatus) && (
            <div className="plugins-scanning-indicator">
              <span className="plugins-spinner" />
              <span>{t("plugins.scanning", { count: scanStatus.discovered })}</span>
            </div>
          )}
          {scanStatus?.phase === "failed" && (
            <div className="plugins-status-failed">
              <Icon name="alert" />
              <span>{t("plugins.statusFailed", { message: scanStatus.error ?? "" })}</span>
            </div>
          )}
          {scanStatus?.phase === "timed_out" && !scanStatus.worker_running && (
            <div className="plugins-status-failed">
              <Icon name="alert" />
              <span>{t("plugins.statusTimedOut")}</span>
            </div>
          )}
        <button
          type="button"
          className="btn-scan-plugins"
          disabled={isScanning}
          onClick={() => void handleStartScan()}
        >
          {isScanning ? (
            <>
              <span className="plugins-spinner-small" />
              {t("plugins.scanning", { count: scanStatus?.discovered ?? 0 })}
            </>
          ) : catalog?.plugins.length ? (
            t("plugins.rescan")
          ) : (
            t("plugins.scan")
          )}
        </button>
        </SettingsRow>
      </SettingsGroup>

      {!query && <>
      {onInsertPlugin && <p className="track-bulk-hint">{t("trackBulk.instrumentFocus")} {t("trackBulk.effectsSelection")}</p>}
      {/* Search and Filters */}
      <div className="plugins-filters-row">
        <div className="plugins-search-input-wrapper">
          <Icon name="search" size={14} />
          <input
            type="text"
            className="plugins-search-input"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder={t("plugins.searchPlaceholder")}
            aria-label={t("plugins.searchPlaceholder")}
          />
          {searchQuery && (
            <button
              type="button"
              className="plugins-search-clear"
              onClick={() => setSearchQuery("")}
              aria-label={t("plugins.clearSearch")}
            >
              <Icon name="close" size={12} />
            </button>
          )}
        </div>

        <select
          className="plugins-filter-select"
          value={formatFilter}
          onChange={(e) => setFormatFilter(e.target.value as "all" | PluginBackendKind)}
          aria-label={t("plugins.formatFilterAll")}
        >
          <option value="all">{t("plugins.formatFilterAll")}</option>
          <option value="vst3">VST3</option>
          <option value="clap">CLAP</option>
          <option value="au">{t("plugins.optionAudioUnit")}</option>
          <option value="builtin">{t("plugins.backendBuiltin")}</option>
        </select>

        <select
          className="plugins-filter-select"
          value={roleFilter}
          onChange={(e) => setRoleFilter(e.target.value as "all" | PluginRole)}
          aria-label={t("plugins.roleFilterAll")}
        >
          <option value="all">{t("plugins.roleFilterAll")}</option>
          <option value="effect">{t("plugins.roleEffect")}</option>
          <option value="instrument">{t("plugins.roleInstrument")}</option>
          <option value="midi_effect">{t("plugins.roleMidi")}</option>
        </select>
      </div>

      {/* Plugins Table / List */}
      <div className="plugins-list-container">
        {loading ? (
          <div className="plugins-loading">
            <span className="plugins-spinner" />
            <p>{t("plugins.loading")}</p>
          </div>
        ) : !catalog ? null : catalog.plugins.length === 0 ? (
          <div className="plugins-empty-box">
            <div className="plugins-empty-icon">
              <Icon name="instrument" size={32} />
            </div>
            <h4>{t("plugins.emptyTitle")}</h4>
            {!isAdvanced && <p>{th("plugins.emptyDesc")}</p>}
            <button
              type="button"
              className="btn-confirm"
              disabled={isScanning}
              onClick={() => void handleStartScan()}
            >
              {t("plugins.scan")}
            </button>
          </div>
        ) : filteredPlugins.length === 0 ? (
          <div className="plugins-no-match">
            <p>{t("plugins.noMatch")}</p>
          </div>
        ) : (
          <div className="plugins-table-container">
            <div className="plugins-disabled-notice" role="note">
              <Icon name="info" size={14} />
              <span>{t("plugins.disabledNotice")}</span>
            </div>
            <div className="plugins-table" role="table" aria-label={t("plugins.installedPluginsAriaLabel")}>
              {filteredPlugins.map((plugin) => (
                <div
                  key={plugin.id}
                  className={`plugins-row ${!plugin.enabled ? "disabled" : ""} ${
                    !plugin.available ? "unavailable" : ""
                  }`}
                  role="row"
                >
                  <div className="plugin-col-enable" role="cell">
                    <input
                      type="checkbox"
                      id={`plugin-toggle-${plugin.id}`}
                      checked={plugin.available && plugin.enabled}
                      disabled={!plugin.available}
                      onChange={() => handleToggleEnable(plugin.id, plugin.enabled)}
                      aria-label={`${t("plugins.toggleEnable")}: ${plugin.name}`}
                    />
                  </div>

                  <div className="plugin-col-info" role="cell">
                    <div className="plugin-name-row">
                      <span className="plugin-name">{plugin.name}</span>
                      <span className={`plugin-badge backend-${plugin.backend}`}>
                        {plugin.backend === "builtin"
                          ? t("plugins.backendBuiltin")
                          : plugin.backend.toUpperCase()}
                      </span>
                      {plugin.available ? (
                        <span className={`plugin-badge role-${plugin.role}`}>
                          {plugin.role === "instrument"
                            ? t("plugins.roleInstrument")
                            : plugin.role === "midi_effect"
                            ? t("plugins.roleMidi")
                            : t("plugins.roleEffect")}
                        </span>
                      ) : (
                        <span className="plugin-badge role-unconfirmed">
                          {t("plugins.roleUnconfirmed")}
                        </span>
                      )}
                      {!plugin.available && (
                        <span
                          className="plugin-badge unavailable"
                          title={plugin.availability_reason ?? t("plugins.unavailable")}
                        >
                          {plugin.availability_reason || t("plugins.unavailable")}
                        </span>
                      )}
                    </div>
                  <div className="plugin-id-row">
                    <span className="plugin-id">{plugin.id}</span>
                    {plugin.bundle_path && (
                      <span className="plugin-path" title={plugin.bundle_path}>
                        {plugin.bundle_path}
                      </span>
                    )}
                  </div>
                </div>

                {onInsertPlugin && (
                  <div className="plugin-col-action" role="cell">
                    <button
                      type="button"
                      className="btn-insert-plugin"
                      disabled={!plugin.enabled || !plugin.available}
                      onClick={() => onInsertPlugin(plugin)}
                      title={t("plugins.insertToTrack")}
                    >
                      {t("plugins.insertToTrack")}
                    </button>
                  </div>
                )}
              </div>
            ))}
            </div>
          </div>
        )}
      </div>

      </>}
      {pathsMatch && <SettingsGroup>
        <details className="plugins-paths-details" open={query ? true : undefined}>
          <summary className="plugins-paths-summary settings-row">
            <strong className="settings-row-copy">{t("plugins.vst3Paths")} &amp; {t("plugins.clapPaths")}</strong>
            <ChevronRight size={16} aria-hidden="true" />
          </summary>
          {/* VST3 Paths */}
          <div className="plugins-path-group">
            <label className="plugins-group-label">{t("plugins.vst3Paths")}</label>
            <ul className="plugins-path-list">
              {preferences.vst3_paths.map((p, idx) => (
                <li key={`vst3-${idx}`} className="plugins-path-item">
                  <span className="plugins-path-text">{p}</span>
                  <button
                    type="button"
                    className="plugins-path-remove-btn"
                    onClick={() => handleRemovePath("vst3", idx)}
                    aria-label={`${t("plugins.removePath")}: ${p}`}
                  >
                    <Icon name="delete" size={14} />
                  </button>
                </li>
              ))}
            </ul>
            <div className="plugins-add-path-row">
              <input
                type="text"
                className="plugins-path-input"
                value={newVst3Path}
                onChange={(e) => setNewVst3Path(e.target.value)}
                placeholder={t("plugins.pathPlaceholder")}
                aria-label={t("plugins.vst3Paths")}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    handleAddPath("vst3");
                  }
                }}
              />
              <button
                type="button"
                className="plugins-btn-add-path"
                onClick={() => handleAddPath("vst3")}
              >
                {t("plugins.addPath")}
              </button>
            </div>
          </div>

          {/* CLAP Paths */}
          <div className="plugins-path-group">
            <label className="plugins-group-label">{t("plugins.clapPaths")}</label>
            <ul className="plugins-path-list">
              {preferences.clap_paths.map((p, idx) => (
                <li key={`clap-${idx}`} className="plugins-path-item">
                  <span className="plugins-path-text">{p}</span>
                  <button
                    type="button"
                    className="plugins-path-remove-btn"
                    onClick={() => handleRemovePath("clap", idx)}
                    aria-label={`${t("plugins.removePath")}: ${p}`}
                  >
                    <Icon name="delete" size={14} />
                  </button>
                </li>
              ))}
            </ul>
            <div className="plugins-add-path-row">
              <input
                type="text"
                className="plugins-path-input"
                value={newClapPath}
                onChange={(e) => setNewClapPath(e.target.value)}
                placeholder={t("plugins.pathPlaceholder")}
                aria-label={t("plugins.clapPaths")}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    handleAddPath("clap");
                  }
                }}
              />
              <button
                type="button"
                className="plugins-btn-add-path"
                onClick={() => handleAddPath("clap")}
              >
                {t("plugins.addPath")}
              </button>
            </div>
          </div>
        </details>
      </SettingsGroup>}
    </div>
  );
}
