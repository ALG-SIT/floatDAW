import { AppIcon } from "./AppIcon";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Icon, type IconName } from "./Icon";
import SettingsModal from "./SettingsModal";
import { applyThemePreference } from "../theme";
import { formatMessage, useI18n } from "../i18n";
import type { Language } from "../i18n";
import type {
  AppSettings,
  InputDeviceInfo,
  OutputDeviceView,
  PluginScanStatus,
  ProjectTemplateEntry,
  RecentProject,
  SampleProjectItem,
  StartupProjectChoice,
  StartupState,
  TemplateItem,
} from "../types";
import { invoke } from "@tauri-apps/api/core";
import type { LoopLibraryIndexStatus } from "./LoopLibrary";
import { CloseButton } from "./CloseButton";

export type StartupHubTab = "home" | "recent" | "templates" | "samples";

const factoryTileIcon: Record<string, IconName | undefined> = { recording: "audio", beat: "tempoLane", mixing: "mix" };

export interface StartupHubProps {
  startupState?: StartupState;
  lastError?: string | null;
  recentProjects?: RecentProject[];
  templates?: (ProjectTemplateEntry | TemplateItem)[];
  samples?: SampleProjectItem[];
  onChooseProject: (choice: StartupProjectChoice) => Promise<void> | void;
  onCreateFromTemplate?: (templateId: string, path?: string) => Promise<void> | void;
  onRemoveRecent?: (path: string) => Promise<void> | void;
  onRefreshRecents?: () => Promise<void> | void;
  onRefreshTemplates?: () => Promise<void> | void;
  onRetry?: () => void;
  onClearError?: () => void;
  busy?: boolean;
  initialTab?: StartupHubTab;
  pluginScanStatus?: PluginScanStatus | null;
}

/** Formats a last-opened timestamp relative to now in the given UI language. */
export function formatRelativeTime(unix: number, language: Language): string {
  if (!unix || isNaN(unix)) return "";
  const ms = unix < 1e11 ? unix * 1000 : unix;
  const diffSec = Math.floor((Date.now() - ms) / 1000);

  if (diffSec < 60) {
    return formatMessage(language, "hub.justNow");
  }
  const relative = new Intl.RelativeTimeFormat(language, { numeric: "auto" });
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) {
    return relative.format(-diffMin, "minute");
  }
  const diffHours = Math.floor(diffMin / 60);
  if (diffHours < 24) {
    return relative.format(-diffHours, "hour");
  }
  const diffDays = Math.floor(diffHours / 24);
  if (diffDays < 7) {
    return relative.format(-diffDays, "day");
  }

  return new Intl.DateTimeFormat(language, {
    month: "short",
    day: "numeric",
    year: diffDays > 365 ? "numeric" : undefined,
  }).format(new Date(ms));
}

function getTemplateDisplayName(
  item: ProjectTemplateEntry | TemplateItem | SampleProjectItem,
  t: (key: any, vars?: Record<string, string | number>) => string,
): string {
  if ("factory_key" in item && item.factory_key) {
    const key = `factory.${item.factory_key}.name`;
    const val = t(key);
    if (val && val !== key) return val;
  }
  return item.name;
}

function getTemplateDisplayDesc(
  item: ProjectTemplateEntry | TemplateItem | SampleProjectItem,
  t: (key: any, vars?: Record<string, string | number>) => string,
): string {
  if ("factory_key" in item && item.factory_key) {
    const key = `factory.${item.factory_key}.desc`;
    const val = t(key);
    if (val && val !== key) return val;
  }
  return item.description;
}

export function getPluginRequirements(requiredPlugins?: string[]) {
  if (!requiredPlugins || requiredPlugins.length === 0) {
    return { externalCount: 0, hasBuiltin: false, externalPlugins: [] };
  }
  const external = requiredPlugins.filter((p) => !p.startsWith("builtin:"));
  const hasBuiltin = requiredPlugins.some((p) => p.startsWith("builtin:"));
  return {
    externalCount: external.length,
    hasBuiltin,
    externalPlugins: external,
  };
}

export function StartupHub({
  startupState,
  lastError,
  recentProjects = [],
  templates = [],
  samples = [],
  onChooseProject,
  onCreateFromTemplate,
  onRemoveRecent,
  onRetry,
  onClearError,
  busy = false,
  initialTab = "home",
  pluginScanStatus,
}: StartupHubProps) {
  const { t, th, isAdvanced, language, setLanguage, setTerminologyMode } = useI18n();
  const [showSamples, setShowSamples] = useState(initialTab === "samples");
  const [searchQuery, setSearchQuery] = useState("");

  // SettingsModal state
  const [showSettings, setShowSettings] = useState(false);
  const [appSettings, setAppSettings] = useState<AppSettings | null>(null);
  const savedTerminologyMode = appSettings?.general.terminology_mode;
  useEffect(() => { if (savedTerminologyMode) setTerminologyMode(savedTerminologyMode); }, [savedTerminologyMode, setTerminologyMode]);
  const [outputDevices, setOutputDevices] = useState<OutputDeviceView[]>([]);
  const [inputDevices, setInputDevices] = useState<InputDeviceInfo[]>([]);
  const [settingsBusy, setSettingsBusy] = useState(false);
  const [settingsLoading, setSettingsLoading] = useState(false);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [settingsNotice, setSettingsNotice] = useState<string | null>(null);

  const containerRef = useRef<HTMLDivElement>(null);
  const saveQueueRef = useRef<Promise<boolean>>(Promise.resolve(true));
  const settingsRequestRef = useRef(0);

  // Surface retryable visible error when reading settings fails
  const openSettings = useCallback(async () => {
    const request = ++settingsRequestRef.current;
    setShowSettings(true);
    setSettingsError(null);
    setSettingsNotice(null);
    setSettingsLoading(true);

    try {
      const loaded = await invoke<AppSettings>("get_app_settings");
      if (request !== settingsRequestRef.current) return;
      setAppSettings(loaded);

      // Best-effort device listing
      const [outputs, inputs] = await Promise.all([
        invoke<OutputDeviceView[]>("output_devices").catch(() => []),
        invoke<InputDeviceInfo[]>("recording_inputs").catch(() => []),
      ]);
      if (request !== settingsRequestRef.current) return;
      setOutputDevices(outputs);
      setInputDevices(inputs);
    } catch (err) {
      if (request === settingsRequestRef.current) {
        setSettingsError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (request === settingsRequestRef.current) setSettingsLoading(false);
    }
  }, []);

  const changeLoopFolder = async (folder?: string) => {
    if (settingsBusy) return;
    setSettingsBusy(true);
    setSettingsError(null);
    try {
      if (folder === undefined) await invoke("add_loop_folder");
      else await invoke("remove_loop_folder", { folder });
      setAppSettings(await invoke<AppSettings>("get_app_settings"));
    } catch (error) {
      setSettingsError(error instanceof Error ? error.message : String(error));
    } finally {
      setSettingsBusy(false);
    }
  };

  // Loop analysis runs on the library, not a project, so Settings offers it before one is open.
  const [loopIndexStatus, setLoopIndexStatus] = useState<LoopLibraryIndexStatus | null>(null);
  const pollLoopIndexStatus = useCallback(async () => {
    const status = await invoke<LoopLibraryIndexStatus>("get_loop_library_index_status");
    setLoopIndexStatus(status);
    return status;
  }, []);
  const reanalyzeLoops = useCallback(async () => {
    await invoke("reanalyze_loop_library");
    await pollLoopIndexStatus();
  }, [pollLoopIndexStatus]);
  const rescanLoops = useCallback(async () => {
    await invoke("refresh_loop_library_index");
    await pollLoopIndexStatus();
  }, [pollLoopIndexStatus]);

  const closeSettings = useCallback(() => {
    settingsRequestRef.current += 1;
    setShowSettings(false);
    setSettingsLoading(false);
  }, []);

  // Serialize settings saves, rollback on failure, distinguish saved pending audio
  const persistSettings = useCallback(
    (next: AppSettings, applyAudio: boolean) => {
      // A save supersedes any in-flight read from an earlier dialog opening.
      settingsRequestRef.current += 1;
      setSettingsLoading(false);
      const prev = appSettings;
      setAppSettings(next);
      setSettingsBusy(true);
      setSettingsError(null);
      setSettingsNotice(null);

      saveQueueRef.current = saveQueueRef.current.then(async () => {
        try {
          await invoke("set_app_settings", { settings: next, applyAudio });
          if (applyAudio) {
            // Projectless state: audio settings are saved to disk and will be applied upon project open
            setSettingsNotice(t("settings.savedPending"));
          }
          return true;
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          setSettingsError(t("settings.applyFailed", { message: msg }));
          // Rollback to previous valid state
          if (prev) {
            setAppSettings(prev);
          } else {
            void invoke<AppSettings>("get_app_settings")
              .then((reloaded) => setAppSettings(reloaded))
              .catch(() => {});
          }
          return false;
        } finally {
          setSettingsBusy(false);
        }
      });
      return saveQueueRef.current;
    },
    [appSettings, t],
  );

  // Keyboard shortcuts (Cmd+N, Cmd+O, Cmd+,, Escape)
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (showSettings) {
        if (e.key === "Escape" && !settingsBusy) {
          e.preventDefault();
          closeSettings();
        }
        return;
      }

      const isModifier = e.metaKey || e.ctrlKey;
      if (isModifier && e.key.toLowerCase() === "n" && !busy) {
        e.preventDefault();
        void onChooseProject({ kind: "new" });
      } else if (isModifier && e.key.toLowerCase() === "o" && !busy) {
        e.preventDefault();
        void onChooseProject({ kind: "open" });
      } else if (isModifier && e.key === ",") {
        e.preventDefault();
        void openSettings();
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [showSettings, settingsBusy, busy, onChooseProject, openSettings, closeSettings]);

  // Filtered recent projects
  const filteredRecents = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return recentProjects;
    return recentProjects.filter(
      (p) =>
        p.name.toLowerCase().includes(q) || p.path.toLowerCase().includes(q),
    );
  }, [recentProjects, searchQuery]);

  // Split real API template entries into templates and samples
  const templateList = useMemo(() => {
    return templates.filter((item) => {
      // The dedicated blank tile already covers this factory entry.
      if ("factory_key" in item && item.factory_key === "empty") return false;
      if ("kind" in item && item.kind) {
        return item.kind === "template";
      }
      return true; // legacy TemplateItem
    });
  }, [templates]);

  const sampleList = useMemo(() => {
    const fromTemplates = templates.filter(
      (item) => "kind" in item && item.kind === "sample",
    );
    return [...fromTemplates, ...samples];
  }, [templates, samples]);

  const displayError =
    (startupState?.phase === "error" ? startupState.error : null) || lastError;

  return (
    <div
      ref={containerRef}
      className="startup-hub-layout"
      data-testid="startup-hub"
    >
      <header className="hub-top">
        <div className="startup-hub-brand">
          <AppIcon className="startup-hub-logo-mark" />
          <span className="startup-hub-brand-title">Float</span>
        </div>
        <div className="startup-hub-search-bar">
          <input type="search" value={searchQuery} placeholder={t("hub.recentSearchPlaceholder")}
            aria-label={t("hub.recentSearchPlaceholder")}
            onChange={(event) => { setSearchQuery(event.target.value); setShowSamples(false); }} />
        </div>
        <button type="button" className="startup-hub-btn startup-hub-open-btn" disabled={busy}
          data-testid="action-open-project" aria-label={t("hub.openProject")} aria-keyshortcuts="Meta+O Control+O"
          title={`${t("hub.openProject")} (⌘O)`} onClick={() => onChooseProject({ kind: "open" })}>
          <Icon name="folderOpen" size={16} />
        </button>
        <button type="button" className="startup-hub-btn startup-hub-settings-btn" onClick={openSettings}>
          {t("hub.settings")}
        </button>
      </header>

      {/* Main Content Area */}
      <main className="startup-hub-content">
        {/* Inline Error Banner - does not auto disappear; user can retry or start another project */}
        {displayError && (
          <div
            className="startup-hub-error-banner"
            role="alert"
            data-testid="startup-hub-error-banner"
          >
            <Icon name="alert" size={20} />
            <div className="startup-hub-error-message">
              <strong>{t("hub.startupError")}</strong>
              <span>{displayError}</span>
            </div>
            {onRetry && (
              <button
                type="button"
                className="startup-hub-btn startup-hub-btn-secondary"
                onClick={onRetry}
              >
                <Icon name="refresh" size={14} />
                <span>{t("hub.retry")}</span>
              </button>
            )}
            {onClearError && (
              <CloseButton size="sm" className="notice-dismiss" label={t("hub.closeError")} onClick={onClearError} />
            )}
          </div>
        )}

        {!showSamples && <>
          <section aria-labelledby="hub-start-title">
            <h1 className="hub-section-title" id="hub-start-title">{t("hubS.start")}</h1>
            <div className="hub-tiles">
              <button type="button" className="hub-tile" disabled={busy} data-testid="action-new-project"
                aria-keyshortcuts="Meta+N Control+N" title={`${t("factory.empty.name")} (⌘N)`}
                onClick={() => onChooseProject({ kind: "new" })}>
                <span className="hub-tile-art"><Icon name="plus" size={20} /></span>
                <strong>{t("factory.empty.name")}</strong>
              </button>
              {templateList.map((template) => {
                const count = "tracks" in template ? template.tracks : undefined;
                const requirements = getPluginRequirements("required_plugins" in template ? template.required_plugins : undefined);
                const desc = isAdvanced ? "" : getTemplateDisplayDesc(template, t);
                const factoryIcon = "factory_key" in template && template.factory_key ? factoryTileIcon[template.factory_key] : undefined;
                const metadata = [count != null ? t("hubS.trackCount", { count }) : desc,
                  "user_created" in template && template.user_created ? t("template.userBadge") : undefined,
                  "badge" in template ? template.badge : undefined,
                  "bpm" in template && template.bpm != null ? `${template.bpm} BPM` : undefined,
                  requirements.externalCount > 0 ? t("template.pluginsRequired", { count: requirements.externalCount })
                    : requirements.hasBuiltin ? t("template.builtinIncluded") : undefined,
                ].filter(Boolean);
                const detail = [...new Set([desc, ...metadata].filter(Boolean))].join(" · ");
                return <button type="button" key={template.id} className="hub-tile" disabled={busy || !onCreateFromTemplate}
                  title={detail || undefined} aria-description={detail || undefined} onClick={() => onCreateFromTemplate?.(template.id)}>
                  <span className="hub-tile-art"><Icon name={factoryIcon || "template"} size={20} /></span>
                  <strong>{getTemplateDisplayName(template, t)}</strong>
                  {!factoryIcon && metadata.length > 0 && <small className="hub-tile-detail" aria-hidden="true">{metadata.join(" · ")}</small>}
                </button>;
              })}
              <button type="button" className="hub-tile" disabled={busy} onClick={() => setShowSamples(true)}>
                <span className="hub-tile-art"><Icon name="play" size={20} /></span>
                <strong>{t("hub.samples")}</strong>
              </button>
            </div>
          </section>
          <section aria-labelledby="hub-recent-title">
            <h2 className="hub-section-title" id="hub-recent-title">{t("hub.recentTitle")}</h2>
            {filteredRecents.length ? <ul className="hub-recents" role="list">
              {filteredRecents.map((project) => (
                <li key={project.path} className={`hub-recent ${project.available ? "" : "unavailable"}`}>
                  <button type="button" className="startup-hub-recent-open-btn" disabled={busy || !project.available}
                    onClick={() => onChooseProject({ kind: "open", path: project.path })} title={project.path}>
                    <span className="hub-recent-icon" data-color={(project.name.codePointAt(0) ?? 0) % 3} aria-hidden="true">
                      {Array.from(project.name)[0] || <Icon name="fileAudio" size={18} />}
                    </span>
                    <span className="startup-hub-recent-info">
                      <strong className="startup-hub-recent-name">{project.name}</strong>
                      <small className="startup-hub-recent-path">{project.path}</small>
                      {!project.available && <small>{t("hub.recentUnavailable")}</small>}
                    </span>
                  </button>
                  <div className="hub-recent-actions">
                    {!project.available && <button className="startup-hub-btn" disabled={busy}
                      onClick={() => onChooseProject({ kind: "open" })}>{t("hubS.locate")}</button>}
                    {onRemoveRecent && <button type="button" className="hub-remove startup-hub-row-action" disabled={busy}
                      onClick={() => onRemoveRecent(project.path)} title={th("hub.recentRemoveHint") || undefined}
                      aria-label={`${t("hub.recentRemove")}: ${project.name}`}><Icon name="delete" size={17} /></button>}
                  </div>
                  <span className="hub-recent-time">{formatRelativeTime(project.last_opened_unix, language)}</span>
                </li>
              ))}
            </ul> : searchQuery.trim() && <p className="hub-empty">{t("hub.recentNoResults")}</p>}
          </section>
        </>}

        {/* SAMPLES TAB */}
        {showSamples && (
          <div className="startup-hub-tab-pane" data-testid="tab-pane-samples">
            <header className="startup-hub-header">
              <button type="button" className="startup-hub-btn" onClick={() => setShowSamples(false)}>{t("hub.backToHub")}</button>
              <h1>{t("hub.samplesTitle")}</h1>
              {!isAdvanced && <p className="startup-hub-lead">{th("hub.samplesDesc")}</p>}
            </header>

            {sampleList.length === 0 ? (
              <div className="startup-hub-empty-state">
                <Icon name="sample" size={48} />
                <h2>{t("hub.samplesEmptyTitle")}</h2>
                {!isAdvanced && <p>{th("hub.samplesEmptyDesc")}</p>}
                <div className="startup-hub-empty-actions">
                  <button
                    type="button"
                    className="startup-hub-btn startup-hub-btn-primary"
                    disabled={busy}
                    onClick={openSettings}
                  >
                    <Icon name="settings" size={16} />
                    <span>{t("hub.samplesOpenSettings")}</span>
                  </button>
                  <button
                    type="button"
                    className="startup-hub-btn"
                    disabled={busy}
                    onClick={() => onChooseProject({ kind: "open" })}
                  >
                    <Icon name="folderOpen" size={16} />
                    <span>{t("hub.openProject")}</span>
                  </button>
                </div>
              </div>
            ) : (
              <div className="startup-hub-card-grid">
                {sampleList.map((sample) => {
                  const displayName = getTemplateDisplayName(sample, t);
                  const displayDesc = getTemplateDisplayDesc(sample, t);
                  const isUser = "user_created" in sample && sample.user_created;
                  const reqs = getPluginRequirements(
                    "required_plugins" in sample ? sample.required_plugins : undefined,
                  );
                  const author = "author" in sample ? sample.author : undefined;
                  const genre = "genre" in sample ? sample.genre : undefined;
                  const isAvailable = "available" in sample ? sample.available : true;
                  const path = "path" in sample ? sample.path : undefined;

                  return (
                    <div key={sample.id} className="startup-hub-item-card">
                      <div className="startup-hub-item-header">
                        <strong>{displayName}</strong>
                        {isUser && (
                          <span className="startup-hub-tag startup-hub-tag-user">
                            {t("template.userBadge")}
                          </span>
                        )}
                        {genre && <span className="startup-hub-tag">{genre}</span>}
                      </div>
                      {author && (
                        <span className="startup-hub-item-author">
                          by {author}
                        </span>
                      )}
                      {!isAdvanced && <p>{displayDesc}</p>}
                      {(reqs.externalCount > 0 || reqs.hasBuiltin) && (
                        <div className="startup-hub-item-meta">
                          {reqs.externalCount > 0 ? (
                            <span>
                              {t("template.pluginsRequired", { count: reqs.externalCount })}
                            </span>
                          ) : (
                            <span className="startup-hub-tag startup-hub-tag-builtin">
                              {t("template.builtinIncluded")}
                            </span>
                          )}
                        </div>
                      )}
                      <button
                        type="button"
                        className="startup-hub-btn startup-hub-btn-primary"
                        disabled={busy || isAvailable === false}
                        onClick={() => {
                          if (onCreateFromTemplate) {
                            void onCreateFromTemplate(sample.id);
                          } else if (path) {
                            void onChooseProject({ kind: "open", path });
                          } else {
                            void onChooseProject({ kind: "open" });
                          }
                        }}
                      >
                        <Icon name="play" size={14} />
                        <span>{t("template.openSample")}</span>
                      </button>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </main>
      <footer className="hub-footer">
        <span>Float DAW</span>
        {pluginScanStatus?.phase === "ready" && <span>{t("plugins.statusReady", { count: pluginScanStatus.discovered })}</span>}
      </footer>


      {/* Settings Dialog when loaded */}
      {showSettings && appSettings && (
        <SettingsModal
          settings={appSettings}
          onAddLoopFolder={() => void changeLoopFolder()}
          onRemoveLoopFolder={folder => void changeLoopFolder(folder)}
          loopIndexStatus={loopIndexStatus}
          onPollLoopIndex={pollLoopIndexStatus}
          onReanalyzeLoops={reanalyzeLoops}
          onRescanLoops={rescanLoops}
          outputDevices={outputDevices}
          inputDevices={inputDevices}
          busy={settingsBusy}
          notice={settingsNotice}
          error={settingsError}
          onChangeLanguage={(lang) => {
            setLanguage(lang);
            void persistSettings(
              {
                ...appSettings,
                general: { ...appSettings.general, language: lang },
              },
              false,
            );
          }}
          onChangeTerminology={(mode) => {
            void persistSettings(
              {
                ...appSettings,
                general: { ...appSettings.general, terminology_mode: mode },
              },
              false,
            );
          }}
          onChangeDefaultInstrument={(default_instrument) => {
            void persistSettings(
              {
                ...appSettings,
                general: { ...appSettings.general, default_instrument },
              },
              false,
            );
          }}
          onChangeTheme={(theme) => {
            applyThemePreference(theme);
            void persistSettings(
              {
                ...appSettings,
                general: { ...appSettings.general, theme },
              },
              false,
            );
          }}
          onChangeAudio={(audio) => {
            void persistSettings({ ...appSettings, audio }, false);
          }}
          onApplyAudio={() => {
            void persistSettings(appSettings, true);
          }}
          onChangeAi={(ai) => persistSettings({ ...appSettings, ai }, false)}
          onClose={closeSettings}
        />
      )}

      {/* Visible Retryable Settings Error Dialog when read settings fails */}
      {showSettings && !appSettings && (
        <div
          className="export-dialog-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="settings-error-dialog-title"
        >
          <div className="export-dialog-content settings-dialog">
            <div className="settings-header modal-header">
              <h2 id="settings-error-dialog-title">{t("settings.title")}</h2>
              <CloseButton label={t("common.close")} onClick={closeSettings} />
            </div>
            <div className="settings-section">
              <div
                className={settingsLoading ? "settings-notice" : "settings-error-banner"}
                role={settingsLoading ? "status" : "alert"}
                data-testid="settings-load-error"
              >
                <Icon name="alert" size={20} />
                <span>
                  {settingsLoading ? t("settings.loading") : settingsError ||
                    t("settings.loadFailed", { message: "Unknown error" })}
                </span>
              </div>
              <div className="export-actions">
                <button
                  type="button"
                  className="btn-confirm"
                  disabled={settingsBusy}
                  onClick={() => void openSettings()}
                >
                  <Icon name="refresh" size={14} />
                  <span>{t("settings.retry")}</span>
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
