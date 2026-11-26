import { PluginScanNotice } from "./PluginScanNotice";
import { AppIcon } from "./AppIcon";
import { handleNativeTextEdit } from "../nativeTextEdit";
import { useCallback, useEffect, useRef, useState } from "react";
import App from "../App";
import { StartupHub } from "./StartupHub";
import { Icon } from "./Icon";
import { ProgressIndicator } from "./ProgressIndicator";
import { useI18n } from "../i18n";
import type {
  ProjectTemplateEntry,
  PluginScanStatus,
  RecentProject,
  StartupProjectChoice,
  StartupState,
} from "../types";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export interface StartupShellProps {
  /** Optional initial state for testing or overrides */
  initialState?: StartupState;
  /** Optional recent projects for testing */
  initialRecentProjects?: RecentProject[];
  /** Project selection already in progress when the shell first mounts. */
  initialProjectChoice?: StartupProjectChoice;
  /** Optional initial templates for testing */
  initialTemplates?: ProjectTemplateEntry[];
  /** Optional bypass for headless/test environments */
  disablePolling?: boolean;
}

export function isCommandNotFoundError(err: unknown): boolean {
  if (!err) return false;
  const msg = (err instanceof Error ? err.message : String(err)).toLowerCase();
  return (
    msg.includes("command not found") ||
    msg.includes("unknown command") ||
    msg.includes("not found") ||
    msg.includes("404") ||
    msg.includes("unsupported")
  );
}

export function StartupShell({
  initialState,
  initialRecentProjects,
  initialProjectChoice,
  initialTemplates,
  disablePolling = false,
}: StartupShellProps) {
  const { t } = useI18n();

  const [startupState, setStartupState] = useState<StartupState>(
    initialState ?? { phase: "hub", error: null },
  );
  const [lastError, setLastError] = useState<string | null>(
    initialState?.phase === "error" ? initialState.error : null,
  );
  const [recentProjects, setRecentProjects] = useState<RecentProject[]>(
    initialRecentProjects ?? [],
  );
  const [templates, setTemplates] = useState<ProjectTemplateEntry[]>(
    initialTemplates ?? [],
  );
  const [busy, setBusy] = useState(false);
  const [pendingChoice, setPendingChoice] = useState<StartupProjectChoice | null>(
    initialProjectChoice ?? null,
  );
  const [skipProjectStartOnReady, setSkipProjectStartOnReady] = useState(false);
  const [pluginScanStatus, setPluginScanStatus] = useState<PluginScanStatus | null>(null);
  const [pluginScanChecked, setPluginScanChecked] = useState(false);
  const scanDeadlinePassed = useRef(false);

  const [pendingProjectName, setPendingProjectName] = useState<string | null>(() =>
    resolveProjectName(initialProjectChoice, initialRecentProjects ?? []),
  );

  const activeRef = useRef(true);
  const inFlightRef = useRef(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const currentPhaseRef = useRef(startupState.phase);
  currentPhaseRef.current = startupState.phase;

  // The app-level catalog starts scanning on the startup worker before a
  // project is opened. Poll its snapshot so a slow scan has a visible startup
  // state and terminal failures/timeouts remain explicit to the user.
  useEffect(() => {
    if (disablePolling) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const poll = async () => {
      try {
        const status = await invoke<PluginScanStatus>("get_plugin_scan_status");
        if (!active) return;
        if (status.phase === "timed_out") scanDeadlinePassed.current = true;
        setPluginScanStatus(status);
        setPluginScanChecked(true);
        if (status.worker_running || status.phase === "scanning" || status.phase === "idle") {
          timer = setTimeout(() => void poll(), 250);
        }
      } catch {
        if (active) setPluginScanChecked(true);
      }
    };
    void poll();
    return () => {
      active = false;
      if (timer !== null) clearTimeout(timer);
    };
  }, [disablePolling]);

  // Clear scheduled poll
  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  // Fetch recent projects
  const refreshRecents = useCallback(async () => {
    try {
      const recents = await invoke<RecentProject[]>("get_recent_projects");
      if (activeRef.current && Array.isArray(recents)) {
        setRecentProjects(recents);
      }
    } catch {
      // Best-effort; fallback to existing or empty
    }
  }, []);

  // Fetch templates & samples
  const refreshTemplates = useCallback(async () => {
    try {
      const list = await invoke<ProjectTemplateEntry[]>("list_project_templates");
      if (activeRef.current && Array.isArray(list)) {
        setTemplates(list);
      }
    } catch {
      // Best-effort; fallback to existing or empty
    }
  }, []);

  // Single poll iteration with concurrency guard
  const pollOnce = useCallback(async (): Promise<StartupState | null> => {
    if (!activeRef.current || inFlightRef.current) return null;
    inFlightRef.current = true;

    try {
      const nextState = await invoke<StartupState>("get_startup_state");
      if (!activeRef.current) return null;

      if (nextState && typeof nextState === "object" && "phase" in nextState) {
        setStartupState(nextState);
        if (nextState.phase === "error" && nextState.error) {
          setLastError(nextState.error);
        }
        return nextState;
      }
      return null;
    } catch (err) {
      if (!activeRef.current || typeof window === "undefined") return null;

      // Treat failure as actionable error; do not blanket fallback to ready
      const errorMsg = err instanceof Error ? err.message : String(err);
      const errorState: StartupState = { phase: "error", error: errorMsg };
      setStartupState(errorState);
      setLastError(errorMsg);
      return errorState;
    } finally {
      inFlightRef.current = false;
    }
  }, []);

  // Schedule next adaptive poll
  const scheduleNext = useCallback(
    (delayMs: number) => {
      clearTimer();
      if (!activeRef.current || currentPhaseRef.current === "ready") return;

      timerRef.current = setTimeout(async () => {
        timerRef.current = null;
        if (!activeRef.current || typeof window === "undefined") return;
        const result = await pollOnce();
        if (!activeRef.current || typeof window === "undefined") return;

        // Adaptive polling frequency based on resulting phase:
        // - 'loading': 200ms (fast updates while project loads)
        // - 'hub': 1000ms (idle updates)
        // - 'error': stop automatic polling so errors do not auto-disappear
        // - 'ready': stops polling
        const nextPhase = result?.phase ?? currentPhaseRef.current;
        if (nextPhase === "loading") {
          scheduleNext(200);
        } else if (nextPhase === "hub") {
          scheduleNext(1000);
        }
      }, delayMs);
    },
    [clearTimer, pollOnce],
  );

  // Initial poll and lifecycle
  useEffect(() => {
    activeRef.current = true;

    if (disablePolling) {
      return () => {
        activeRef.current = false;
        clearTimer();
      };
    }

    void refreshRecents();
    void refreshTemplates();

    void (async () => {
      const initial = await pollOnce();
      if (activeRef.current && initial?.phase !== "ready") {
        if (initial?.phase === "loading") {
          scheduleNext(200);
        } else if (initial?.phase === "hub") {
          scheduleNext(1000);
        }
      }
    })();

    return () => {
      activeRef.current = false;
      clearTimer();
    };
  }, [clearTimer, disablePolling, pollOnce, refreshRecents, refreshTemplates, scheduleNext]);

  // Action: Choose project
  const handleChooseProject = useCallback(
    async (choice: StartupProjectChoice) => {
      if (choice.kind === "new") setSkipProjectStartOnReady(true);
      setPendingProjectName(resolveProjectName(choice, recentProjects));
      setBusy(true);
      setPendingChoice(choice);
      clearTimer();

      try {
        await invoke("choose_startup_project", {
          kind: choice.kind,
          path: choice.path,
        });

        // Query real backend state immediately
        const immediate = await pollOnce();
        if (activeRef.current) {
          if (immediate?.phase === "loading") {
            scheduleNext(200);
          } else if (immediate?.phase === "hub") {
            // User cancelled native picker; returned to hub cleanly
            setPendingChoice(null);
            setPendingProjectName(null);
            setSkipProjectStartOnReady(false);
            scheduleNext(1000);
          }
        }
      } catch (err) {
        if (!activeRef.current) return;
        const msg = err instanceof Error ? err.message : String(err);
        setStartupState({ phase: "error", error: msg });
        setLastError(msg);
      } finally {
        if (activeRef.current) {
          setBusy(false);
        }
      }
    },
    [clearTimer, pollOnce, recentProjects, scheduleNext],
  );

  // Action: Create startup project from template or playable sample
  const handleCreateFromTemplate = useCallback(
    async (templateId: string, path?: string) => {
      setSkipProjectStartOnReady(true);
      const template = templates.find((item) => item.id === templateId);
      setPendingProjectName(template?.name ?? (path ? projectNameFromPath(path) : null));
      setPendingChoice({ kind: "new", path });
      setBusy(true);
      clearTimer();

      try {
        await invoke("create_startup_from_template", {
          templateId,
          template_id: templateId,
          path,
        });

        const immediate = await pollOnce();
        if (activeRef.current) {
          if (immediate?.phase === "loading") {
            scheduleNext(200);
          } else if (immediate?.phase === "hub") {
            // Native picker cancelled
            setPendingChoice(null);
            setPendingProjectName(null);
            setSkipProjectStartOnReady(false);
            scheduleNext(1000);
          }
        }
      } catch (err) {
        if (!activeRef.current) return;
        const msg = err instanceof Error ? err.message : String(err);
        setStartupState({ phase: "error", error: msg });
        setLastError(msg);
      } finally {
        if (activeRef.current) {
          setBusy(false);
        }
      }
    },
    [clearTimer, pollOnce, scheduleNext, templates],
  );

  // Action: Remove recent project
  const handleRemoveRecent = useCallback(
    async (path: string) => {
      try {
        // Optimistic UI update
        setRecentProjects((prev) => prev.filter((p) => p.path !== path));
        await invoke("remove_recent_project", { path });
      } catch {
        // Re-fetch on error to ensure sync
        void refreshRecents();
      }
    },
    [refreshRecents],
  );

  // Action: Retry from error - properly rearms polling
  const handleRetry = useCallback(async () => {
    clearTimer();
    setLastError(null);
    setStartupState({ phase: "hub", error: null });
    const res = await pollOnce();
    void refreshRecents();
    void refreshTemplates();
    if (activeRef.current) {
      const nextPhase = res?.phase ?? "hub";
      if (nextPhase === "loading") {
        scheduleNext(200);
      } else if (nextPhase === "hub") {
        scheduleNext(1000);
      }
    }
  }, [clearTimer, pollOnce, refreshRecents, refreshTemplates, scheduleNext]);

  // Action: Return to hub from error view while preserving last error inline
  const handleReturnToHub = useCallback(() => {
    clearTimer();
    setSkipProjectStartOnReady(false);
    setStartupState({ phase: "hub", error: null });
    scheduleNext(1000);
  }, [clearTimer, scheduleNext]);

  useEffect(() => {
    if (startupState.phase !== "hub" || busy) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen<string>("float://native-menu-action", event => {
      if (cancelled || handleNativeTextEdit(event.payload) || document.querySelector('[role="dialog"][aria-modal="true"]')) return;
      if (event.payload === "project.new" || event.payload === "project.open") {
        void handleChooseProject({ kind: event.payload === "project.new" ? "new" : "open" });
      } else if (event.payload === "view.settings") {
        document.querySelector<HTMLButtonElement>(".startup-hub-settings-btn")?.click();
      }
    }).then(stop => { if (cancelled) stop(); else unlisten = stop; }).catch(() => undefined);
    return () => { cancelled = true; unlisten?.(); };
  }, [startupState.phase, busy, handleChooseProject]);

  // 1. Ready phase -> Mount the full existing DAW App!
  if (startupState.phase === "ready") {
    if (!disablePolling && !pluginScanChecked) {
      return <PluginScanStartupView status={null} />;
    }
    if (pluginScanStatus?.phase === "scanning" && !scanDeadlinePassed.current) {
      return <PluginScanStartupView status={pluginScanStatus} />;
    }
    return <>
      <PluginScanNotice status={pluginScanStatus} />
      <App
        skipProjectStart={skipProjectStartOnReady || (startupState.non_interactive ?? false)}
        pluginCatalogVersion={pluginScanStatus ? String(pluginScanStatus.catalog_revision) : undefined}
      />
    </>;
  }

  if (!disablePolling && pluginScanStatus?.phase === "scanning" && !scanDeadlinePassed.current) {
    return <PluginScanStartupView status={pluginScanStatus} />;
  }
  // 2. Loading phase -> Elegant loading screen without fake cancel
  if (startupState.phase === "loading") {
    const loadingMessage =
      pendingChoice?.kind === "new"
        ? t("hub.creatingProject")
        : t("hub.loadingProject");

    return (
      <div className="startup-hub-layout startup-loading-view" data-testid="startup-loading">
        <div className="startup-loading-card startup-project-loading-card">
          <div className="startup-loading-brand">
            <AppIcon className="startup-hub-logo-mark" />
            <span>Float</span>
          </div>
          <h2 className={pendingProjectName ? "startup-loading-project-name" : undefined}>
            {pendingProjectName ?? loadingMessage}
          </h2>
          {pendingProjectName && (
            <p className="startup-loading-hint" role="status">{loadingMessage}</p>
          )}
          <ProgressIndicator variant="bar" label={loadingMessage} />
        </div>
      </div>
    );
  }

  // 3. Error phase -> Actionable error screen with Retry and Return to Hub
  if (startupState.phase === "error") {
    return (
      <div className="startup-hub-layout startup-error-view" data-testid="startup-error">
        <div className="startup-error-card">
          <div className="startup-error-icon" aria-hidden="true">
            <Icon name="alert" size={36} />
          </div>
          <h2>{t("hub.startupError")}</h2>
          <p className="startup-error-detail">
            {startupState.error || t("hub.startupErrorUnknown")}
          </p>
          <PluginScanNotice status={pluginScanStatus} />
          {pluginScanStatus?.phase === "ready" && pluginScanStatus.scan_id > 0 && <p>{t("plugins.reopenAfterScan")}</p>}
          <div className="startup-error-actions">
            <button
              type="button"
              className="startup-hub-btn startup-hub-btn-primary"
              onClick={() => void handleRetry()}
            >
              <Icon name="refresh" size={16} />
              <span>{t("hub.retry")}</span>
            </button>
            <button
              type="button"
              className="startup-hub-btn"
              onClick={handleReturnToHub}
            >
              <span>{t("hub.backToHub")}</span>
            </button>
          </div>
        </div>
      </div>
    );
  }

  // 4. Hub phase -> Full-window StartupHub
  return (
    <>
    <PluginScanNotice status={pluginScanStatus} />
    <StartupHub
      startupState={startupState}
      pluginScanStatus={pluginScanStatus}
      lastError={lastError}
      recentProjects={recentProjects}
      templates={templates}
      onChooseProject={handleChooseProject}
      onCreateFromTemplate={handleCreateFromTemplate}
      onRemoveRecent={handleRemoveRecent}
      onRefreshRecents={refreshRecents}
      onRefreshTemplates={refreshTemplates}
      onRetry={() => void handleRetry()}
      onClearError={() => setLastError(null)}
      busy={busy}
    />
    </>
  );
}

function projectNameFromPath(path: string): string {
  const normalized = path.replace(/\\/g, "/").replace(/\/+$/, "");
  const name = normalized.slice(normalized.lastIndexOf("/") + 1);
  return name.replace(/\.floatproj$/i, "") || path;
}

function resolveProjectName(
  choice: StartupProjectChoice | null | undefined,
  recentProjects: RecentProject[],
): string | null {
  if (!choice?.path) return null;
  return recentProjects.find((project) => project.path === choice.path)?.name
    ?? projectNameFromPath(choice.path);
}

function PluginScanStartupView({
  status,
  onContinue,
}: {
  status: PluginScanStatus | null;
  onContinue?: () => void;
}) {
  const { t } = useI18n();
  const phase = status?.phase;
  const finishedWithIssue = phase === "failed" || phase === "timed_out";
  return (
    <div className="startup-hub-layout startup-loading-view" data-testid="plugin-scan-startup">
      <div className="startup-loading-card">
        <AppIcon className="startup-hub-logo-mark" />
        {!finishedWithIssue && (
          <div className="startup-loading-spinner" aria-hidden="true">
            <Icon name="loader" size={28} />
          </div>
        )}
        <h1 className="startup-brand">Float</h1>
        {!finishedWithIssue && <ProgressIndicator variant="bar" label={t("hub.pluginScanTitle")} />}
        <h2>
          {finishedWithIssue
            ? t("hub.pluginScanIssue")
            : status?.stage === "validating"
              ? t("hub.pluginScanChecking")
              : t("hub.pluginScanTitle")}
        </h2>
        <p className="startup-loading-hint" role="status">
          {status?.discovered
            ? t("hub.pluginScanProgress", { count: status.discovered })
            : t("hub.pluginScanChecking")}
        </p>
        {status?.error && <p className="startup-error-detail">{status.error}</p>}
        {onContinue && (
          <button
            type="button"
            className="startup-hub-btn startup-hub-btn-primary"
            onClick={onContinue}
          >
            <span>{t("hub.pluginScanContinue")}</span>
          </button>
        )}
      </div>
    </div>
  );
}
