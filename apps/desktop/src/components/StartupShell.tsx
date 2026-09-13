import { useCallback, useEffect, useRef, useState } from "react";
import App from "../App";
import { StartupHub } from "./StartupHub";
import { Icon } from "./Icon";
import { useI18n } from "../i18n";
import type {
  RecentProject,
  StartupProjectChoice,
  StartupState,
} from "../types";
import { invoke } from "@tauri-apps/api/core";
import { isRemoteBackendEnabled } from "../remoteBackend";

export interface StartupShellProps {
  /** Optional initial state for testing or overrides */
  initialState?: StartupState;
  /** Optional recent projects for testing */
  initialRecentProjects?: RecentProject[];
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
  disablePolling = false,
}: StartupShellProps) {
  const { t } = useI18n();

  const [startupState, setStartupState] = useState<StartupState>(
    initialState ?? { phase: "hub", error: null },
  );
  const [recentProjects, setRecentProjects] = useState<RecentProject[]>(
    initialRecentProjects ?? [],
  );
  const [busy, setBusy] = useState(false);
  const [pendingChoice, setPendingChoice] = useState<StartupProjectChoice | null>(
    null,
  );

  const activeRef = useRef(true);
  const inFlightRef = useRef(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const currentPhaseRef = useRef(startupState.phase);
  currentPhaseRef.current = startupState.phase;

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

  // Single poll iteration with concurrency guard
  const pollOnce = useCallback(async (): Promise<StartupState | null> => {
    if (!activeRef.current || inFlightRef.current) return null;
    inFlightRef.current = true;

    try {
      const nextState = await invoke<StartupState>("get_startup_state");
      if (!activeRef.current) return null;

      if (nextState && typeof nextState === "object" && "phase" in nextState) {
        setStartupState(nextState);
        return nextState;
      }
      return null;
    } catch (err) {
      if (!activeRef.current) return null;

      // In remoteBackend, headless, or mock/test environments without get_startup_state,
      // gracefully transition to ready so App mounts and wait_until_ready handles it.
      if (isCommandNotFoundError(err) || isRemoteBackendEnabled()) {
        const fallback: StartupState = { phase: "ready", error: null };
        setStartupState(fallback);
        return fallback;
      }

      // Real network or backend error
      const errorMsg = err instanceof Error ? err.message : String(err);
      const errorState: StartupState = { phase: "error", error: errorMsg };
      setStartupState(errorState);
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
        const result = await pollOnce();
        if (!activeRef.current) return;

        // Adaptive polling frequency based on resulting phase:
        // - 'loading': 200ms (fast updates while project loads)
        // - 'hub': 1000ms (idle updates)
        // - 'error': 2000ms (slow retry)
        // - 'ready': stops polling
        const nextPhase = result?.phase ?? currentPhaseRef.current;
        if (nextPhase === "loading") {
          scheduleNext(200);
        } else if (nextPhase === "hub") {
          scheduleNext(1000);
        } else if (nextPhase === "error") {
          scheduleNext(2000);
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

    void (async () => {
      const initial = await pollOnce();
      if (activeRef.current && initial?.phase !== "ready") {
        const delay = initial?.phase === "loading" ? 200 : 1000;
        scheduleNext(delay);
      }
    })();

    return () => {
      activeRef.current = false;
      clearTimer();
    };
  }, [clearTimer, disablePolling, pollOnce, refreshRecents, scheduleNext]);

  // Action: Choose project
  const handleChooseProject = useCallback(
    async (choice: StartupProjectChoice) => {
      setBusy(true);
      setPendingChoice(choice);
      clearTimer();

      // Immediately show loading phase
      setStartupState({ phase: "loading", error: null });

      try {
        await invoke("choose_startup_project", {
          kind: choice.kind,
          path: choice.path,
        });

        // Trigger immediate poll after choosing project
        const immediate = await pollOnce();
        if (activeRef.current && immediate?.phase !== "ready") {
          scheduleNext(200);
        }
      } catch (err) {
        if (!activeRef.current) return;
        const msg = err instanceof Error ? err.message : String(err);
        setStartupState({ phase: "error", error: msg });
      } finally {
        if (activeRef.current) {
          setBusy(false);
        }
      }
    },
    [clearTimer, pollOnce, scheduleNext],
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

  // Action: Retry from error
  const handleRetry = useCallback(() => {
    setStartupState({ phase: "hub", error: null });
    void pollOnce();
    void refreshRecents();
  }, [pollOnce, refreshRecents]);

  // Action: Cancel loading and return to hub
  const handleCancelLoading = useCallback(() => {
    setBusy(false);
    setPendingChoice(null);
    setStartupState({ phase: "hub", error: null });
    scheduleNext(1000);
  }, [scheduleNext]);

  // 1. Ready phase -> Mount the full existing DAW App!
  if (startupState.phase === "ready") {
    return <App />;
  }

  // 2. Loading phase -> Elegant loading screen
  if (startupState.phase === "loading") {
    const loadingMessage =
      pendingChoice?.kind === "new"
        ? t("hub.creatingProject")
        : t("hub.loadingProject");

    return (
      <div className="startup-hub-layout startup-loading-view" data-testid="startup-loading">
        <div className="startup-loading-card">
          <div className="startup-hub-logo-mark" aria-hidden="true">
            F
          </div>
          <div className="startup-loading-spinner" aria-hidden="true">
            <Icon name="loader" size={28} />
          </div>
          <h2>{loadingMessage}</h2>
          <p className="startup-loading-hint">{t("hub.loadingEngine")}</p>
          <button
            type="button"
            className="startup-hub-btn startup-loading-cancel"
            onClick={handleCancelLoading}
          >
            <span>{t("hub.cancel")}</span>
          </button>
        </div>
      </div>
    );
  }

  // 3. Error phase -> Actionable error screen
  if (startupState.phase === "error") {
    return (
      <div className="startup-hub-layout startup-error-view" data-testid="startup-error">
        <div className="startup-error-card">
          <div className="startup-error-icon" aria-hidden="true">
            <Icon name="alert" size={36} />
          </div>
          <h2>{t("hub.startupError")}</h2>
          <p className="startup-error-detail">
            {startupState.error || "An unexpected error occurred during startup."}
          </p>
          <div className="startup-error-actions">
            <button
              type="button"
              className="startup-hub-btn startup-hub-btn-primary"
              onClick={handleRetry}
            >
              <Icon name="refresh" size={16} />
              <span>{t("hub.retry")}</span>
            </button>
            <button
              type="button"
              className="startup-hub-btn"
              onClick={() => setStartupState({ phase: "hub", error: null })}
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
    <StartupHub
      startupState={startupState}
      recentProjects={recentProjects}
      onChooseProject={handleChooseProject}
      onRemoveRecent={handleRemoveRecent}
      onRefreshRecents={refreshRecents}
      onRetry={handleRetry}
      busy={busy}
    />
  );
}
