import { AppIcon } from "./AppIcon";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "./Icon";
import SettingsModal from "./SettingsModal";
import { applyThemePreference } from "../theme";
import { formatMessage, useI18n } from "../i18n";
import type { Language } from "../i18n";
import type {
  AppSettings,
  InputDeviceInfo,
  OutputDeviceView,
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
  onRefreshRecents,
  onRefreshTemplates,
  onRetry,
  onClearError,
  busy = false,
  initialTab = "home",
}: StartupHubProps) {
  const { t, language, setLanguage } = useI18n();
  const [activeTab, setActiveTab] = useState<StartupHubTab>(initialTab);
  const [searchQuery, setSearchQuery] = useState("");

  // SettingsModal state
  const [showSettings, setShowSettings] = useState(false);
  const [appSettings, setAppSettings] = useState<AppSettings | null>(null);
  const [outputDevices, setOutputDevices] = useState<OutputDeviceView[]>([]);
  const [inputDevices, setInputDevices] = useState<InputDeviceInfo[]>([]);
  const [settingsBusy, setSettingsBusy] = useState(false);
  const [settingsLoading, setSettingsLoading] = useState(false);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [settingsNotice, setSettingsNotice] = useState<string | null>(null);

  const containerRef = useRef<HTMLDivElement>(null);
  const saveQueueRef = useRef<Promise<void>>(Promise.resolve());
  const prevSettingsRef = useRef<AppSettings | null>(null);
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
      prevSettingsRef.current = prev;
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

  // Quick recents for home tab (max 5)
  const homeRecents = useMemo(
    () => recentProjects.slice(0, 5),
    [recentProjects],
  );

  // Split real API template entries into templates and samples
  const templateList = useMemo(() => {
    return templates.filter((item) => {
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
      {/* Sidebar navigation using accessible ordinary navigation buttons */}
      <aside className="startup-hub-sidebar" aria-label={t("hub.navAriaLabel")}>
        <div className="startup-hub-brand">
          <AppIcon className="startup-hub-logo-mark" />
          <div className="startup-hub-brand-text">
            <span className="startup-hub-brand-title">Float</span>
          </div>
        </div>

        <nav className="startup-hub-nav" aria-label={t("hub.sectionsAriaLabel")}>
          <button
            type="button"
            aria-current={activeTab === "home" ? "page" : undefined}
            className={`startup-hub-nav-item ${activeTab === "home" ? "active" : ""}`}
            onClick={() => setActiveTab("home")}
          >
            <Icon name="home" size={18} />
            <span>{t("hub.home")}</span>
          </button>

          <button
            type="button"
            aria-current={activeTab === "recent" ? "page" : undefined}
            className={`startup-hub-nav-item ${activeTab === "recent" ? "active" : ""}`}
            onClick={() => setActiveTab("recent")}
          >
            <Icon name="recent" size={18} />
            <span>{t("hub.recent")}</span>
            {recentProjects.length > 0 && (
              <span className="startup-hub-nav-badge">
                {recentProjects.length}
              </span>
            )}
          </button>

          <button
            type="button"
            aria-current={activeTab === "templates" ? "page" : undefined}
            className={`startup-hub-nav-item ${activeTab === "templates" ? "active" : ""}`}
            onClick={() => setActiveTab("templates")}
          >
            <Icon name="template" size={18} />
            <span>{t("hub.templates")}</span>
          </button>

          <button
            type="button"
            aria-current={activeTab === "samples" ? "page" : undefined}
            className={`startup-hub-nav-item ${activeTab === "samples" ? "active" : ""}`}
            onClick={() => setActiveTab("samples")}
          >
            <Icon name="sample" size={18} />
            <span>{t("hub.samples")}</span>
          </button>
        </nav>

        <div className="startup-hub-sidebar-footer">
          <button
            type="button"
            className="startup-hub-nav-item startup-hub-settings-btn"
            onClick={openSettings}
            aria-label={t("hub.settings")}
          >
            <Icon name="settings" size={18} />
            <span>{t("hub.settings")}</span>
            <kbd className="startup-hub-keyhint">⌘,</kbd>
          </button>
          <div className="startup-hub-version-info">
            <span>Float DAW</span>
          </div>
        </div>
      </aside>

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

        {/* HOME TAB */}
        {activeTab === "home" && (
          <div className="startup-hub-tab-pane" data-testid="tab-pane-home">
            <header className="startup-hub-home-heading">
              <h1>{t("hub.welcomeTitle")}</h1>
              <div className="startup-hub-action-cards" aria-label={t("hub.welcomeTitle")}>
                <button
                  type="button"
                  className="startup-hub-action startup-hub-action-primary"
                  disabled={busy}
                  onClick={() => onChooseProject({ kind: "new" })}
                  data-testid="action-new-project"
                >
                  <Icon name="plus" size={17} />
                  <span>{t("hub.newProject")}</span>
                  <kbd className="startup-hub-keyhint">⌘N</kbd>
                </button>

                <button
                  type="button"
                  className="startup-hub-action"
                  disabled={busy}
                  onClick={() => onChooseProject({ kind: "open" })}
                  data-testid="action-open-project"
                >
                  <Icon name="folderOpen" size={17} />
                  <span>{t("hub.openProject")}</span>
                  <kbd className="startup-hub-keyhint">⌘O</kbd>
                </button>
              </div>
            </header>

            {/* Recent projects preview on Home */}
            <section className="startup-hub-section">
              <div className="startup-hub-section-header">
                <h2>{t("hub.recentTitle")}</h2>
                {recentProjects.length > 5 && (
                  <button
                    type="button"
                    className="startup-hub-text-btn"
                    onClick={() => setActiveTab("recent")}
                  >
                    {t("hub.recentViewAll", { count: recentProjects.length })}
                  </button>
                )}
              </div>

              {homeRecents.length === 0 ? (
                <div className="startup-hub-empty-state startup-hub-empty-compact">
                  <Icon name="recent" size={32} />
                  <h3>{t("hub.recentEmptyTitle")}</h3>
                  <p>{t("hub.recentEmptyDesc")}</p>
                </div>
              ) : (
                <table
                  className="startup-hub-home-recents-table"
                  aria-label={t("hub.recentTitle")}
                >
                  <thead>
                    <tr>
                      <th scope="col">{t("hub.columnName")}</th>
                      <th scope="col">
                        {t("hub.columnLastOpened")}
                      </th>
                      <th className="startup-hub-table-actions-heading" aria-hidden="true" />
                    </tr>
                  </thead>
                  <tbody>
                  {homeRecents.map((project) => (
                    <tr
                      key={project.path}
                      className={`startup-hub-recent-row ${!project.available ? "unavailable" : ""}`}
                    >
                      <td className="startup-hub-home-project-cell">
                        <button
                          type="button"
                          className="startup-hub-recent-open-btn"
                          disabled={busy || !project.available}
                          onClick={() => onChooseProject({ kind: "open", path: project.path })}
                          title={project.path}
                        >
                          <span className="startup-hub-recent-name">{project.name}</span>
                          {!project.available && (
                            <span className="startup-hub-tag startup-hub-tag-warning">
                              {t("hub.recentUnavailable")}
                            </span>
                          )}
                        </button>
                      </td>
                      <td className="startup-hub-home-date-cell">
                        {formatRelativeTime(project.last_opened_unix, language)}
                      </td>
                      <td className="startup-hub-home-actions-cell">
                        {onRemoveRecent && (
                          <button
                            type="button"
                            className="startup-hub-row-action"
                            disabled={busy}
                            onClick={() => onRemoveRecent(project.path)}
                            aria-label={`${t("hub.recentRemove")}: ${project.name}`}
                            title={t("hub.recentRemove")}
                          >
                            <Icon name="delete" size={15} />
                          </button>
                        )}
                      </td>
                    </tr>
                  ))}
                  </tbody>
                </table>
              )}
            </section>
          </div>
        )}

        {/* RECENT TAB */}
        {activeTab === "recent" && (
          <div className="startup-hub-tab-pane" data-testid="tab-pane-recent">
            <header className="startup-hub-header">
              <h1>{t("hub.recentTitle")}</h1>
              <div className="startup-hub-search-bar">
                <Icon name="search" size={16} />
                <input
                  type="search"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  placeholder={t("hub.recentSearchPlaceholder")}
                  aria-label={t("hub.recentSearchPlaceholder")}
                />
                {searchQuery && (
                  <button
                    type="button"
                    className="startup-hub-search-clear"
                    onClick={() => setSearchQuery("")}
                    aria-label={t("hub.recentClearSearch")}
                  >
                    <Icon name="close" size={14} />
                  </button>
                )}
              </div>
            </header>

            {recentProjects.length === 0 ? (
              <div className="startup-hub-empty-state">
                <Icon name="recent" size={48} />
                <h2>{t("hub.recentEmptyTitle")}</h2>
                <p>{t("hub.recentEmptyDesc")}</p>
                <div className="startup-hub-empty-actions">
                  <button
                    type="button"
                    className="startup-hub-btn startup-hub-btn-primary"
                    disabled={busy}
                    onClick={() => onChooseProject({ kind: "new" })}
                  >
                    <Icon name="plus" size={16} />
                    <span>{t("hub.newProject")}</span>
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
            ) : filteredRecents.length === 0 ? (
              <div className="startup-hub-empty-state startup-hub-empty-compact">
                <p>{t("hub.recentNoResults")}</p>
                <button
                  type="button"
                  className="startup-hub-btn"
                  onClick={() => setSearchQuery("")}
                >
                  <span>{t("hub.recentClearSearch")}</span>
                </button>
              </div>
            ) : (
              <ul className="startup-hub-recents-list" role="list">
                {filteredRecents.map((project) => (
                  <li
                    key={project.path}
                    className={`startup-hub-recent-row ${!project.available ? "unavailable" : ""}`}
                  >
                    <button
                      type="button"
                      className="startup-hub-recent-open-btn"
                      disabled={busy || !project.available}
                      onClick={() =>
                        onChooseProject({ kind: "open", path: project.path })
                      }
                      title={project.path}
                    >
                      <Icon name="fileAudio" size={18} />
                      <div className="startup-hub-recent-info">
                        <span className="startup-hub-recent-name">
                          {project.name}
                        </span>
                        <span className="startup-hub-recent-path">
                          {project.path}
                        </span>
                      </div>
                      {!project.available && (
                        <span className="startup-hub-tag startup-hub-tag-warning">
                          {t("hub.recentUnavailable")}
                        </span>
                      )}
                      <span className="startup-hub-recent-date">
                        {formatRelativeTime(project.last_opened_unix, language)}
                      </span>
                    </button>
                    {onRemoveRecent && (
                      <button
                        type="button"
                        className="startup-hub-row-action"
                        disabled={busy}
                        onClick={() => onRemoveRecent(project.path)}
                        aria-label={`${t("hub.recentRemove")}: ${project.name}`}
                        title={t("hub.recentRemove")}
                      >
                        <Icon name="delete" size={15} />
                      </button>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}

        {/* TEMPLATES TAB */}
        {activeTab === "templates" && (
          <div className="startup-hub-tab-pane" data-testid="tab-pane-templates">
            <header className="startup-hub-header">
              <h1>{t("hub.templatesTitle")}</h1>
              <p className="startup-hub-lead">{t("hub.templatesDesc")}</p>
            </header>

            {templateList.length === 0 ? (
              <div className="startup-hub-empty-state">
                <Icon name="template" size={48} />
                <h2>{t("hub.templatesEmptyTitle")}</h2>
                <p>{t("hub.templatesEmptyDesc")}</p>
                <div className="startup-hub-empty-actions">
                  <button
                    type="button"
                    className="startup-hub-btn startup-hub-btn-primary"
                    disabled={busy}
                    onClick={() => onChooseProject({ kind: "new" })}
                  >
                    <Icon name="plus" size={16} />
                    <span>{t("hub.templatesStartBlank")}</span>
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
                {templateList.map((tmpl) => {
                  const displayName = getTemplateDisplayName(tmpl, t);
                  const displayDesc = getTemplateDisplayDesc(tmpl, t);
                  const isUser = "user_created" in tmpl && tmpl.user_created;
                  const reqs = getPluginRequirements(
                    "required_plugins" in tmpl ? tmpl.required_plugins : undefined,
                  );
                  const legacyBadge = "badge" in tmpl ? tmpl.badge : undefined;
                  const legacyBpm = "bpm" in tmpl ? tmpl.bpm : undefined;
                  const legacyTracks = "tracks" in tmpl ? tmpl.tracks : undefined;

                  return (
                    <div key={tmpl.id} className="startup-hub-item-card">
                      <div className="startup-hub-item-header">
                        <strong>{displayName}</strong>
                        {isUser && (
                          <span className="startup-hub-tag startup-hub-tag-user">
                            {t("template.userBadge")}
                          </span>
                        )}
                        {legacyBadge && (
                          <span className="startup-hub-tag">{legacyBadge}</span>
                        )}
                      </div>
                      <p>{displayDesc}</p>
                      <div className="startup-hub-item-meta">
                        {reqs.externalCount > 0 ? (
                          <span>
                            {t("template.pluginsRequired", { count: reqs.externalCount })}
                          </span>
                        ) : reqs.hasBuiltin ? (
                          <span className="startup-hub-tag startup-hub-tag-builtin">
                            {t("template.builtinIncluded")}
                          </span>
                        ) : null}
                        {legacyBpm && <span>{legacyBpm} BPM</span>}
                        {legacyTracks && <span>{legacyTracks} tracks</span>}
                      </div>
                      <button
                        type="button"
                        className="startup-hub-btn startup-hub-btn-primary"
                        disabled={busy}
                        onClick={() => {
                          if (onCreateFromTemplate) {
                            void onCreateFromTemplate(tmpl.id);
                          } else {
                            void onChooseProject({ kind: "new" });
                          }
                        }}
                      >
                        <Icon name="plus" size={14} />
                        <span>{t("template.createProject")}</span>
                      </button>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}

        {/* SAMPLES TAB */}
        {activeTab === "samples" && (
          <div className="startup-hub-tab-pane" data-testid="tab-pane-samples">
            <header className="startup-hub-header">
              <h1>{t("hub.samplesTitle")}</h1>
              <p className="startup-hub-lead">{t("hub.samplesDesc")}</p>
            </header>

            {sampleList.length === 0 ? (
              <div className="startup-hub-empty-state">
                <Icon name="sample" size={48} />
                <h2>{t("hub.samplesEmptyTitle")}</h2>
                <p>{t("hub.samplesEmptyDesc")}</p>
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
                      <p>{displayDesc}</p>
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
          onChangeAi={(ai) => {
            void persistSettings({ ...appSettings, ai }, false);
          }}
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
