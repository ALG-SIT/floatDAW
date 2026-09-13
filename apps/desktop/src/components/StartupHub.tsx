import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "./Icon";
import SettingsModal from "./SettingsModal";
import { useI18n } from "../i18n";
import type {
  AppSettings,
  InputDeviceInfo,
  OutputDeviceView,
  RecentProject,
  SampleProjectItem,
  StartupProjectChoice,
  StartupState,
  TemplateItem,
} from "../types";
import { invoke } from "@tauri-apps/api/core";

export type StartupHubTab = "home" | "recent" | "templates" | "samples";

export interface StartupHubProps {
  startupState?: StartupState;
  recentProjects?: RecentProject[];
  onChooseProject: (choice: StartupProjectChoice) => Promise<void> | void;
  onRemoveRecent?: (path: string) => Promise<void> | void;
  onRefreshRecents?: () => Promise<void> | void;
  onRetry?: () => void;
  busy?: boolean;
  templates?: TemplateItem[];
  samples?: SampleProjectItem[];
  initialTab?: StartupHubTab;
}

export function formatRelativeTime(unix: number, locale: string): string {
  if (!unix || isNaN(unix)) return "";
  const ms = unix < 1e11 ? unix * 1000 : unix;
  const diffSec = Math.floor((Date.now() - ms) / 1000);

  if (diffSec < 60) {
    return locale.startsWith("ja") ? "たった今" : "Just now";
  }
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) {
    return locale.startsWith("ja")
      ? `${diffMin} 分前`
      : `${diffMin} min${diffMin > 1 ? "s" : ""} ago`;
  }
  const diffHours = Math.floor(diffMin / 60);
  if (diffHours < 24) {
    return locale.startsWith("ja")
      ? `${diffHours} 時間前`
      : `${diffHours} hour${diffHours > 1 ? "s" : ""} ago`;
  }
  const diffDays = Math.floor(diffHours / 24);
  if (diffDays < 7) {
    if (diffDays === 1) {
      return locale.startsWith("ja") ? "昨日" : "Yesterday";
    }
    return locale.startsWith("ja")
      ? `${diffDays} 日前`
      : `${diffDays} days ago`;
  }

  try {
    return new Intl.DateTimeFormat(locale, {
      month: "short",
      day: "numeric",
      year: diffDays > 365 ? "numeric" : undefined,
    }).format(new Date(ms));
  } catch {
    return new Date(ms).toLocaleDateString();
  }
}

export function StartupHub({
  startupState,
  recentProjects = [],
  onChooseProject,
  onRemoveRecent,
  onRefreshRecents,
  onRetry,
  busy = false,
  templates = [],
  samples = [],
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
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [settingsNotice, setSettingsNotice] = useState<string | null>(null);

  const containerRef = useRef<HTMLDivElement>(null);

  const openSettings = useCallback(async () => {
    setSettingsError(null);
    setSettingsNotice(null);
    try {
      const [loaded, outputs, inputs] = await Promise.all([
        invoke<AppSettings>("get_app_settings").catch(() => null),
        invoke<OutputDeviceView[]>("output_devices").catch(() => []),
        invoke<InputDeviceInfo[]>("recording_inputs").catch(() => []),
      ]);
      if (loaded) setAppSettings(loaded);
      setOutputDevices(outputs);
      setInputDevices(inputs);
    } catch (err) {
      setSettingsError(String(err));
    }
    setShowSettings(true);
  }, []);

  const persistSettings = useCallback(
    async (next: AppSettings, applyAudio: boolean) => {
      setAppSettings(next);
      setSettingsBusy(true);
      setSettingsError(null);
      setSettingsNotice(null);
      try {
        await invoke("set_app_settings", { settings: next, applyAudio });
        if (applyAudio) {
          setSettingsNotice(t("settings.applied"));
        }
      } catch (err) {
        setSettingsError(t("settings.applyFailed", { message: String(err) }));
      } finally {
        setSettingsBusy(false);
      }
    },
    [t],
  );

  // Keyboard shortcuts (Cmd+N, Cmd+O, Cmd+,, Escape)
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (showSettings) {
        if (e.key === "Escape" && !settingsBusy) {
          e.preventDefault();
          setShowSettings(false);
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
  }, [showSettings, settingsBusy, busy, onChooseProject, openSettings]);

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

  return (
    <div
      ref={containerRef}
      className="startup-hub-layout"
      data-testid="startup-hub"
    >
      {/* Sidebar navigation */}
      <aside className="startup-hub-sidebar" aria-label="Startup Navigation">
        <div className="startup-hub-brand">
          <div className="startup-hub-logo-mark" aria-hidden="true">
            F
          </div>
          <div className="startup-hub-brand-text">
            <span className="startup-hub-brand-title">FLOAT</span>
            <span className="startup-hub-brand-badge">DAW</span>
          </div>
        </div>

        <nav className="startup-hub-nav" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "home"}
            className={`startup-hub-nav-item ${activeTab === "home" ? "active" : ""}`}
            onClick={() => setActiveTab("home")}
          >
            <Icon name="home" size={18} />
            <span>{t("hub.home")}</span>
          </button>

          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "recent"}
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
            role="tab"
            aria-selected={activeTab === "templates"}
            className={`startup-hub-nav-item ${activeTab === "templates" ? "active" : ""}`}
            onClick={() => setActiveTab("templates")}
          >
            <Icon name="template" size={18} />
            <span>{t("hub.templates")}</span>
          </button>

          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "samples"}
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
      <main className="startup-hub-content" role="tabpanel">
        {/* Hub Error Banner if startupState indicates an error */}
        {startupState?.phase === "error" && (
          <div className="startup-hub-error-banner" role="alert">
            <Icon name="alert" size={20} />
            <div className="startup-hub-error-message">
              <strong>{t("hub.startupError")}</strong>
              <span>{startupState.error || "An unexpected error occurred."}</span>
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
          </div>
        )}

        {/* HOME TAB */}
        {activeTab === "home" && (
          <div className="startup-hub-tab-pane" data-testid="tab-pane-home">
            <header className="startup-hub-header">
              <h1>{t("hub.welcomeTitle")}</h1>
              <p className="startup-hub-lead">{t("hub.welcomeSubtitle")}</p>
            </header>

            {/* Quick Action Cards */}
            <div className="startup-hub-action-cards">
              <button
                type="button"
                className="startup-hub-card startup-hub-card-primary"
                disabled={busy}
                onClick={() => onChooseProject({ kind: "new" })}
                data-testid="action-new-project"
              >
                <div className="startup-hub-card-icon">
                  <Icon name="plus" size={26} />
                </div>
                <div className="startup-hub-card-body">
                  <div className="startup-hub-card-title-row">
                    <strong>{t("hub.newProject")}</strong>
                    <kbd className="startup-hub-keyhint">⌘N</kbd>
                  </div>
                  <p>{t("hub.newProjectDesc")}</p>
                </div>
              </button>

              <button
                type="button"
                className="startup-hub-card"
                disabled={busy}
                onClick={() => onChooseProject({ kind: "open" })}
                data-testid="action-open-project"
              >
                <div className="startup-hub-card-icon">
                  <Icon name="folderOpen" size={26} />
                </div>
                <div className="startup-hub-card-body">
                  <div className="startup-hub-card-title-row">
                    <strong>{t("hub.openProject")}</strong>
                    <kbd className="startup-hub-keyhint">⌘O</kbd>
                  </div>
                  <p>{t("hub.openProjectDesc")}</p>
                </div>
              </button>
            </div>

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
                <ul className="startup-hub-recents-list" role="list">
                  {homeRecents.map((project) => (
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

            {templates.length === 0 ? (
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
                {templates.map((tmpl) => (
                  <div key={tmpl.id} className="startup-hub-item-card">
                    <div className="startup-hub-item-header">
                      <strong>{tmpl.name}</strong>
                      {tmpl.badge && (
                        <span className="startup-hub-tag">{tmpl.badge}</span>
                      )}
                    </div>
                    <p>{tmpl.description}</p>
                    <div className="startup-hub-item-meta">
                      {tmpl.bpm && <span>{tmpl.bpm} BPM</span>}
                      {tmpl.tracks && <span>{tmpl.tracks} tracks</span>}
                    </div>
                    <button
                      type="button"
                      className="startup-hub-btn startup-hub-btn-primary"
                      disabled={busy}
                      onClick={() => onChooseProject({ kind: "new" })}
                    >
                      <Icon name="plus" size={14} />
                      <span>{t("hub.newProject")}</span>
                    </button>
                  </div>
                ))}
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

            {samples.length === 0 ? (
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
                {samples.map((sample) => (
                  <div key={sample.id} className="startup-hub-item-card">
                    <div className="startup-hub-item-header">
                      <strong>{sample.name}</strong>
                      {sample.genre && (
                        <span className="startup-hub-tag">{sample.genre}</span>
                      )}
                    </div>
                    {sample.author && (
                      <span className="startup-hub-item-author">
                        by {sample.author}
                      </span>
                    )}
                    <p>{sample.description}</p>
                    <button
                      type="button"
                      className="startup-hub-btn startup-hub-btn-primary"
                      disabled={busy || !sample.available}
                      onClick={() => {
                        if (sample.path) {
                          void onChooseProject({ kind: "open", path: sample.path });
                        }
                      }}
                    >
                      <Icon name="play" size={14} />
                      <span>{t("hub.openProject")}</span>
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </main>

      {/* SettingsModal Integration */}
      {showSettings && appSettings && (
        <SettingsModal
          settings={appSettings}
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
          onChangeAudio={(audio) => {
            void persistSettings({ ...appSettings, audio }, false);
          }}
          onApplyAudio={() => {
            void persistSettings(appSettings, true);
          }}
          onChangeAi={(ai) => {
            void persistSettings({ ...appSettings, ai }, false);
          }}
          onClose={() => setShowSettings(false)}
        />
      )}
    </div>
  );
}
