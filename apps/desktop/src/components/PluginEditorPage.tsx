import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import type { PluginEditorState } from "../types";
import EffectParamSlider from "./EffectParamSlider";
import { Icon } from "./Icon";
import "../plugin-editor.css";

export interface PluginEditorPageProps {
  instanceId: string;
  /** Testing override to customize sequential poll interval (defaults to 500ms) */
  pollIntervalMs?: number;
}

/** Detects only exact plugin instance not found errors, rejecting generic transport/404 failures */
export function isExactPluginNotFoundError(err: unknown): boolean {
  if (!err) return false;
  const msg = (err instanceof Error ? err.message : String(err)).toLowerCase();
  return (
    msg.includes("instance not found") ||
    msg.includes("plugin instance not found") ||
    msg.includes("is not present in") ||
    msg.includes("not found in project")
  );
}

export function PluginEditorPage({
  instanceId,
  pollIntervalMs = 500,
}: PluginEditorPageProps) {
  const { t } = useI18n();

  const [state, setState] = useState<PluginEditorState | null>(null);
  const [loading, setLoading] = useState(true);
  const [isClosed, setIsClosed] = useState(false);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const isClosedRef = useRef(false);
  const inFlightPollRef = useRef(false);
  const inFlightCommitRef = useRef(false);
  const currentRevisionRef = useRef<number>(0);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const scheduleNextPoll = useCallback(() => {
    if (isClosedRef.current) return;
    clearTimer();
    timerRef.current = setTimeout(() => {
      void pollState();
    }, pollIntervalMs);
  }, [pollIntervalMs, clearTimer]);

  const pollState = useCallback(async () => {
    if (isClosedRef.current || inFlightPollRef.current) return;

    inFlightPollRef.current = true;
    try {
      const res = await invoke<PluginEditorState>("get_plugin_editor_state", {
        instanceId,
      });

      if (isClosedRef.current) return;

      if (!res || !res.instance_id) {
        isClosedRef.current = true;
        setIsClosed(true);
        clearTimer();
        return;
      }

      // Revision reconciliation: discard older revisions from previous polls
      if (res.revision < currentRevisionRef.current) {
        return;
      }

      // Protect in-flight commit: do not overwrite local pending updates with background poll
      if (!inFlightCommitRef.current) {
        currentRevisionRef.current = res.revision;
        setState(res);
      }
    } catch (err) {
      if (isClosedRef.current) return;
      // Only transition to closed state on exact plugin instance not found
      if (isExactPluginNotFoundError(err)) {
        isClosedRef.current = true;
        setIsClosed(true);
        clearTimer();
        return;
      }
      // Generic transport failures (e.g. temporary network/IPC hiccup) do NOT close the state.
      // Next poll will retry.
    } finally {
      inFlightPollRef.current = false;
      setLoading(false);
      if (!isClosedRef.current) {
        scheduleNextPoll();
      }
    }
  }, [instanceId, clearTimer, scheduleNextPoll]);

  // Initial fetch and cleanup on unmount
  useEffect(() => {
    isClosedRef.current = false;
    currentRevisionRef.current = 0;
    setLoading(true);
    setIsClosed(false);
    setErrorMessage(null);

    void pollState();

    return () => {
      isClosedRef.current = true;
      clearTimer();
      // NOTE: Unmount must NOT invoke close_plugin_editor!
      // React StrictMode intentionally mounts/unmounts/remounts effects,
      // and closing the native window during effect cleanup is a bug.
      // Only explicit close requests or OS-level window destruction close the window.
    };
  }, [instanceId, clearTimer, pollState]);

  // Handle parameter commit with optimistic update and visible rollback on rejection
  const handleParamCommit = useCallback(
    async (paramId: string, nextValue: number): Promise<boolean> => {
      inFlightCommitRef.current = true;
      const baseRevision = currentRevisionRef.current;

      try {
        const updatedState = await invoke<PluginEditorState>(
          "set_plugin_editor_parameter",
          {
            instanceId,
            paramId,
            value: nextValue,
            baseRevision,
          },
        );

        if (updatedState && typeof updatedState.revision === "number") {
          currentRevisionRef.current = updatedState.revision;
          setState(updatedState);
        }
        setErrorMessage(null);
        return true;
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setErrorMessage(
          msg && !msg.toLowerCase().includes("failed")
            ? `${t("pluginEditor.errorRollback")} (${msg})`
            : t("pluginEditor.errorRollback"),
        );
        // Returning false causes EffectParamSlider to rollback to its last committed value
        return false;
      } finally {
        inFlightCommitRef.current = false;
      }
    },
    [instanceId, t],
  );

  const handleCloseWindow = useCallback(async () => {
    isClosedRef.current = true;
    clearTimer();

    try {
      await invoke("close_plugin_editor", {
        instanceId,
      });
    } catch {
      // Best-effort
    }

    try {
      const { getCurrentWebviewWindow } = await import("@tauri-apps/api/webviewWindow");
      await getCurrentWebviewWindow().close();
    } catch {
      if (typeof window !== "undefined" && typeof window.close === "function") {
        window.close();
      }
    }
  }, [instanceId, clearTimer]);

  if (loading && !state && !isClosed) {
    return (
      <div className="plugin-editor-container plugin-editor-loading">
        <div className="plugin-editor-spinner" />
        <p>{t("pluginEditor.loading")}</p>
      </div>
    );
  }

  if (isClosed || !state) {
    return (
      <main
        className="plugin-editor-container plugin-editor-closed"
        role="status"
        aria-live="polite"
      >
        <div className="plugin-editor-closed-card">
          <div className="plugin-editor-closed-icon">
            <Icon name="alert" size={32} />
          </div>
          <h2>{t("pluginEditor.notFoundTitle")}</h2>
          <p>{t("pluginEditor.notFoundDesc")}</p>
          <button
            type="button"
            className="plugin-editor-close-btn"
            onClick={handleCloseWindow}
          >
            {t("pluginEditor.closeWindow")}
          </button>
        </div>
      </main>
    );
  }

  return (
    <main className="plugin-editor-container">
      <header className="plugin-editor-header">
        <div className="plugin-editor-identity">
          <span className="plugin-editor-backend-badge">
            {state.plugin_id.backend}
          </span>
          <h1 className="plugin-editor-title">{state.name}</h1>
          <span
            className={`plugin-editor-status-badge ${
              state.enabled ? "enabled" : "bypassed"
            }`}
          >
            {state.enabled
              ? t("pluginEditor.enabled")
              : t("pluginEditor.bypassed")}
          </span>
        </div>
        <div className="plugin-editor-header-actions">
          <span
            className="plugin-editor-revision-tag"
            title={`Revision ${state.revision}`}
          >
            rev {state.revision}
          </span>
          <button
            type="button"
            className="plugin-editor-header-close-btn"
            onClick={handleCloseWindow}
            aria-label={t("pluginEditor.closeWindow")}
            title={t("pluginEditor.closeWindow")}
          >
            ✕
          </button>
        </div>
      </header>

      {errorMessage && (
        <div className="plugin-editor-error-banner" role="alert">
          <Icon name="alert" />
          <span className="plugin-editor-error-text">{errorMessage}</span>
          <button
            type="button"
            className="plugin-editor-error-dismiss"
            onClick={() => setErrorMessage(null)}
            aria-label="Dismiss error"
          >
            ✕
          </button>
        </div>
      )}

      <div className="plugin-editor-body">
        {state.parameters.length === 0 ? (
          <p className="plugin-editor-no-params">
            {t("pluginEditor.noParameters")}
          </p>
        ) : (
          <div className="plugin-editor-param-grid">
            {state.parameters.map((param) => (
              <div key={param.id} className="plugin-editor-param-item">
                <EffectParamSlider
                  name={param.name || param.id}
                  paramId={param.id}
                  minimum={param.minimum}
                  maximum={param.maximum}
                  defaultValue={param.default_value}
                  value={param.value}
                  step="0.01"
                  onCommit={handleParamCommit}
                />
                {param.unit && (
                  <span className="plugin-editor-param-unit">{param.unit}</span>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </main>
  );
}
