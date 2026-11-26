import { BUILTIN_INSTRUMENT_TITLES } from "../builtinInstruments";
import { handleNativeTextEdit } from "../nativeTextEdit";
import { listen } from "@tauri-apps/api/event";
import { installTransportSpaceOwner } from "../transportShortcut";
import { TransportToggleCancelled, TransportToggleClient } from "../transportToggleClient";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import type { PluginEditorParameter, PluginEditorState } from "../types";
import EffectParamSlider from "./EffectParamSlider";
import { KNOWN_CHOICES, quantizeChoice } from "./GenericEffectParameterGrid";
import { Icon } from "./Icon";
import { CloseButton } from "./CloseButton";
import { SYNTH_WAVEFORMS } from "./SynthDevice";
import { BuiltinDeviceHost, resolveBuiltinDevice } from "./devices/BuiltinDeviceHost";
import { formatDb, formatHz, formatMs, formatRatio } from "./devices/deviceMath";
import "../plugin-editor.css";

export interface PluginEditorPageProps {
  instanceId: string;
  /** Testing override to customize sequential poll interval (defaults to 500ms) */
  pollIntervalMs?: number;
  /** Live device meter poll interval; 0 disables metering (defaults to 50ms) */
  meterIntervalMs?: number;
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

/** Check if backend kind is exact built-in */
export function isExactBuiltin(backend: string): boolean {
  const lower = (backend || "").toLowerCase();
  return lower === "builtin" || lower === "built_in";
}

/** Check if plugin is the exact built-in float synth */
export function isExactBuiltinSynth(backend: string, pluginId: string): boolean {
  if (!isExactBuiltin(backend)) return false;
  const rawId = (pluginId || "").toLowerCase();
  return rawId === "float.synth" || rawId === "builtin:float.synth";
}

const BUILTIN_EFFECT_I18N_KEYS: Record<string, MessageKey> = {
  ...BUILTIN_INSTRUMENT_TITLES,
  "float.eq": "effect.eq.name",
  "float.comp": "effect.comp.name",
  "float.delay": "effect.delay.name",
  "float.reverb": "effect.reverb.name",
  "float.limiter": "effect.limiter.name",
  "float.saturator": "effect.saturator.name",
  "float.chorus": "effect.chorus.name",
  "float.gate": "effect.gate.name",
  "float.preamp": "effect.preamp.name",
};

const BUILTIN_PARAM_I18N_KEYS: Record<string, MessageKey> = {
  attack_ms: "synth.attack",
  decay_ms: "synth.decay",
  sustain: "synth.sustain",
  release_ms: "synth.release",
  filter_cutoff_hz: "synth.cutoff",
  filter_resonance: "synth.resonance",
  filter_env_amount: "synth.filterEnv",
  velocity_sensitivity: "synth.velocity",
  gain_db: "synth.gain",
  waveform: "synth.waveform",
};

/** Get localized or cleanly formatted backend label */
export function getBackendLabel(
  backend: string,
  t: (key: MessageKey, vars?: Record<string, string | number>) => string,
): string {
  if (isExactBuiltin(backend)) {
    const val = t("plugins.backendBuiltin");
    return val && val !== "plugins.backendBuiltin" ? val : "Built-in";
  }
  const lower = (backend || "").toLowerCase();
  if (lower === "vst3") return "VST3";
  if (lower === "au") return "AU";
  if (lower === "clap") return "CLAP";
  return backend.toUpperCase();
}

/** Format plugin identifier into a clean display name if path or 4-char code */
export function formatPluginIdName(backend: string, id: string): string {
  const lower = (backend || "").toLowerCase();
  if (lower === "vst3") {
    const cleaned = id.replace(/\\/g, "/");
    const fileName = cleaned.split("/").filter(Boolean).pop() ?? id;
    return fileName.replace(/\.vst3$/i, "");
  }
  if (lower === "au") {
    const parts = id.split(":");
    if (parts.length >= 2) {
      return `AU: ${parts[1]}`;
    }
  }
  return id;
}

/** Clean up parameter name by stripping trailing UUID or raw index suffixes */
export function cleanParamName(name: string): string {
  if (!name) return "";
  const cleaned = name
    .replace(/\s*\([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\)$/, "")
    .trim();
  return cleaned || name;
}

/** Get localized plugin display name, requiring exact backend builtin for built-in effects/synth */
export function getPluginDisplayName(
  backend: string,
  id: string,
  name: string,
  t: (key: MessageKey, vars?: Record<string, string | number>) => string,
): string {
  if (isExactBuiltinSynth(backend, id)) {
    return t("synth.title");
  }

  if (isExactBuiltin(backend)) {
    const rawKey = (id || "").toLowerCase().replace(/^builtin:/, "");
    const key = BUILTIN_EFFECT_I18N_KEYS[rawKey];
    if (key) {
      return t(key);
    }
  }

  if (
    name &&
    name !== id &&
    !name.startsWith("aumu:") &&
    !name.startsWith("aufx:") &&
    !name.toLowerCase().endsWith(".vst3")
  ) {
    return name;
  }

  return formatPluginIdName(backend, id);
}

/** Get localized parameter label for built-in audio effects and synth */
export function getParamDisplayName(
  backend: string,
  pluginId: string,
  paramId: string,
  paramName: string,
  t: (key: MessageKey, vars?: Record<string, string | number>) => string,
  ordinal = 1,
): string {
  if (isExactBuiltin(backend)) {
    const key = BUILTIN_PARAM_I18N_KEYS[paramId];
    if (key) {
      return t(key);
    }
  }
  const cleaned = cleanParamName(paramName);
  const rawIndex = cleaned.match(/^#(\d+)$/);
  if (rawIndex) {
    return t("pluginEditor.parameterNumber", {
      number: Number(rawIndex[1]) + 1,
    });
  }
  if (!cleaned || cleaned === paramId) {
    return t("pluginEditor.parameterNumber", { number: ordinal });
  }
  return cleaned;
}

/** Show the exchanged value domain without inventing vendor physical units. */
export function sanitizeUnit(unit: string | null | undefined): string | null {
  if (!unit) return null;
  const lower = unit.trim().toLowerCase();
  if (lower === "normalized") return "0–1";
  if (["choice", "numeric", "none", "raw"].includes(lower)) {
    return null;
  }
  return unit.trim();
}

/** Compute step and display formatting for generic/AU/VST plugin parameters */
export function computeParamStepAndFormat(param: PluginEditorParameter): {
  step: number;
  format?: (value: number) => string;
} {
  const range = param.maximum - param.minimum;
  const unitLower = (param.unit || "").trim().toLowerCase();

  if (
    unitLower === "choice" ||
    unitLower === "semitones" ||
    unitLower === "st" ||
    unitLower === "notes" ||
    unitLower === "octaves"
  ) {
    return {
      step: 1,
      format: (val: number) => Math.round(val).toString(),
    };
  }

  if (unitLower === "hz") {
    return {
      step: range > 1000 ? 1 : 0.1,
      format: formatHz,
    };
  }

  if (unitLower === "ms") {
    return {
      step: range > 100 ? 1 : 0.01,
      format: formatMs,
    };
  }

  if (unitLower === "s") {
    return {
      step: 0.01,
      format: (v: number) => `${v.toFixed(2)} s`,
    };
  }

  if (unitLower === "db") {
    return {
      step: 0.1,
      format: (v: number) => formatDb(v),
    };
  }

  if (unitLower === ":1" || unitLower === "ratio") {
    return {
      step: 0.1,
      format: formatRatio,
    };
  }

  if (unitLower === "%") {
    return {
      step: 1,
      format: (v: number) => `${Math.round(v)}%`,
    };
  }

  if (param.minimum === 0 && param.maximum === 1) {
    return {
      step: 0.01,
      format: (v: number) => `${Math.round(v * 100)}%`,
    };
  }

  const step = range > 100 ? 1 : range > 10 ? 0.1 : 0.01;
  return {
    step,
    format: (v: number) => Number(v.toFixed(2)).toString(),
  };
}

export function PluginEditorPage({
  instanceId,
  pollIntervalMs = 500,
  meterIntervalMs = 50,
}: PluginEditorPageProps) {
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen<string>("float://native-menu-action", event => {
      if (!cancelled) handleNativeTextEdit(event.payload);
    }).then(stop => { if (cancelled) stop(); else unlisten = stop; }).catch(() => undefined);
    return () => { cancelled = true; unlisten?.(); };
  }, []);

  // Detached editor webview: Space is forwarded to the main window, the single owner of transport
  // state, instead of toggling here (this webview has no transport projection).
  // Registered when this editor opens, released when it closes: closed editors never hold a transport slot.
  const transportClient = useRef<TransportToggleClient | null>(null);
  useEffect(() => {
    const client = new TransportToggleClient({
      register: () => invoke<string>("transport_register"),
      release: ticket => invoke("transport_release", { ticket }),
      toggle: requestId => invoke("transport_toggle", { requestId }),
    });
    transportClient.current = client;
    const stopOwner = installTransportSpaceOwner(window, () => {
      client.toggle().catch(error => {
        if (error instanceof TransportToggleCancelled || transportClient.current !== client) return;
        setTransportError(error instanceof Error ? error.message : String(error));
      });
    });
    return () => {
      stopOwner();
      if (transportClient.current === client) transportClient.current = null;
      void client.close();
    };
  }, []);

  const { t } = useI18n();

  const [state, setState] = useState<PluginEditorState | null>(null);
  const [transportError, setTransportError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [isClosed, setIsClosed] = useState(false);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [parameterPage, setParameterPage] = useState(0);

  const isClosedRef = useRef(false);
  const inFlightPollRef = useRef(false);
  const inFlightCommitRef = useRef(false);
  const powerPendingRef = useRef(false);
  const [powerPending, setPowerPending] = useState(false);
  const currentRevisionRef = useRef<number>(0);
  const currentGenerationRef = useRef<number | undefined>(undefined);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  // Use a stable ref for pollState to eliminate the circular closure dependency with scheduleNextPoll
  const pollStateRef = useRef<() => Promise<void>>(async () => {});

  const scheduleNextPoll = useCallback(() => {
    if (isClosedRef.current) return;
    clearTimer();
    timerRef.current = setTimeout(() => {
      void pollStateRef.current();
    }, pollIntervalMs);
  }, [pollIntervalMs, clearTimer]);

  const pollState = useCallback(async () => {
    if (isClosedRef.current || inFlightPollRef.current) return;

    inFlightPollRef.current = true;
    try {
      const res = await invoke<PluginEditorState | null>("get_plugin_editor_state", {
        instanceId,
        knownRevision: currentRevisionRef.current,
        knownGeneration: currentGenerationRef.current,
      });

      if (isClosedRef.current) return;

      if (res === null) { setLoadError(null); return; }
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

      setLoadError(null);

      // Protect in-flight commit: do not overwrite local pending updates with background poll
      if (!inFlightCommitRef.current && !powerPendingRef.current) {
        currentRevisionRef.current = res.revision;
        currentGenerationRef.current = res.graph_generation;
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
      // Generic transport failures (e.g. temporary network/IPC hiccup, sandbox starting up) do NOT close the state.
      // Next poll will retry.
      const msg = err instanceof Error ? err.message : String(err);
      setLoadError(msg);
    } finally {
      inFlightPollRef.current = false;
      setLoading(false);
      if (!isClosedRef.current) {
        scheduleNextPoll();
      }
    }
  }, [instanceId, clearTimer, scheduleNextPoll]);

  // Keep pollStateRef synchronized with the latest pollState callback
  useEffect(() => {
    pollStateRef.current = pollState;
  }, [pollState]);

  // Initial fetch and cleanup on unmount
  useEffect(() => {
    isClosedRef.current = false;
    currentRevisionRef.current = 0;
    currentGenerationRef.current = undefined;
    setLoading(true);
    setIsClosed(false);
    setErrorMessage(null);
    setLoadError(null);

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

  const setDeviceEnabled = async (enabled: boolean) => {
    if (powerPendingRef.current || inFlightCommitRef.current || isClosedRef.current) return;
    powerPendingRef.current = true;
    setPowerPending(true);
    try {
      const updated = await invoke<PluginEditorState>("set_plugin_editor_enabled", {
        instanceId, enabled, baseRevision: currentRevisionRef.current,
      });
      if (isClosedRef.current) return;
      currentRevisionRef.current = updated.revision;
      currentGenerationRef.current = updated.graph_generation;
      setState(updated);
      setErrorMessage(null);
    } catch {
      if (!isClosedRef.current) setErrorMessage(t("pluginEditor.errorRollback"));
    } finally {
      powerPendingRef.current = false;
      setPowerPending(false);
      // Poll immediately after completion to pick up intervening main-window edits.
      void pollStateRef.current();
    }
  };

  // Handle parameter commit with optimistic update and visible rollback on rejection
  const handleParamCommit = useCallback(
    async (paramId: string, nextValue: number): Promise<boolean> => {
      if (powerPendingRef.current) return false;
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
        // Returning false causes slider to rollback to its last committed value
        return false;
      } finally {
        inFlightCommitRef.current = false;
      }
    },
    [instanceId, t],
  );

  // set_plugin_editor_parameters を介して単一のIPC呼び出しでインスタンススコープの複数値をアトミックに適用
  const handleApplyValues = useCallback(
    async (values: Record<string, number>): Promise<boolean> => {
      if (powerPendingRef.current) return false;
      inFlightCommitRef.current = true;
      const baseRevision = currentRevisionRef.current;

      try {
        const updatedState = await invoke<PluginEditorState>(
          "set_plugin_editor_parameters",
          {
            instanceId,
            parameters: values,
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
        // リジェクト時は state を更新せず既存の値をそのまま保持
        return false;
      } finally {
        inFlightCommitRef.current = false;
      }
    },
    [instanceId, t],
  );

  // One gesture is one CommandBus transaction: single values keep the single-parameter command.
  const handleDeviceCommit = useCallback(
    (values: Record<string, number>): Promise<boolean> => {
      const entries = Object.entries(values);
      if (entries.length === 1) return handleParamCommit(entries[0][0], entries[0][1]);
      return handleApplyValues(values);
    },
    [handleApplyValues, handleParamCommit],
  );

  // Mid-gesture audition only; the engine refuses what it cannot preview and the commit stays authoritative.
  const handleDevicePreview = useCallback(
    (paramId: string, value: number) =>
      invoke<boolean>("preview_plugin_editor_parameter", { instanceId, paramId, value }),
    [instanceId],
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

  const paramsMap = useMemo(() => {
    const map: Record<string, number> = {};
    if (state?.parameters) {
      for (const p of state.parameters) {
        map[p.id] = p.value;
      }
    }
    return map;
  }, [state]);

  const filteredParameters = useMemo(() => {
    if (!state?.parameters) return [];
    if (!searchQuery.trim()) return state.parameters;
    const q = searchQuery.trim().toLowerCase();
    return state.parameters.filter((param, index) => {
      const label = getParamDisplayName(
        state.plugin_id.backend,
        state.plugin_id.id,
        param.id,
        param.name,
        t,
        index + 1,
      ).toLowerCase();
      return label.includes(q) || param.id.toLowerCase().includes(q);
    });
  }, [state?.parameters, state?.plugin_id, searchQuery, t]);

  const pageCount = Math.max(1, Math.ceil(filteredParameters.length / 48));
  const currentPage = Math.min(parameterPage, pageCount - 1);
  const visibleParameters = filteredParameters.slice(currentPage * 48, (currentPage + 1) * 48);

  // M03: the grid previously called state.parameters.indexOf(param) per visible
  // row (O(48*N) identity scans per render, N=2,983 for Vital). Ordinals keep
  // their original meaning: 1-based position in the full parameter list.
  const paramOrdinal = useMemo(() => {
    const map = new Map<string, number>();
    state?.parameters.forEach((param, index) => {
      if (!map.has(param.id)) map.set(param.id, index + 1);
    });
    return map;
  }, [state?.parameters]);

  if (isClosed) {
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

  if (!state) {
    if (loadError) {
      return (
        <main
          className="plugin-editor-container plugin-editor-closed"
          role="status"
          aria-live="polite"
        >
          <div className="plugin-editor-closed-card">
            <div className="plugin-editor-closed-icon" style={{ color: "var(--danger, #ef4444)" }}>
              <Icon name="alert" size={32} />
            </div>
            <h2>{t("pluginEditor.title")}</h2>
            <p>{t("pluginEditor.openFailed", { message: loadError })}</p>
            <div style={{ display: "flex", gap: "8px" }}>
              <button
                type="button"
                className="plugin-editor-retry-btn"
                onClick={() => {
                  setLoading(true);
                  setLoadError(null);
                  void pollState();
                }}
              >
                {t("device.retry")}
              </button>
              <button
                type="button"
                className="plugin-editor-close-btn"
                onClick={handleCloseWindow}
              >
                {t("pluginEditor.closeWindow")}
              </button>
            </div>
          </div>
        </main>
      );
    }

    return (
      <div className="plugin-editor-container plugin-editor-loading">
        <div className="plugin-editor-spinner" />
        <p>{t("pluginEditor.loading")}</p>
      </div>
    );
  }

  const backendLabel = getBackendLabel(state.plugin_id.backend, t);
  const displayName = getPluginDisplayName(
    state.plugin_id.backend,
    state.plugin_id.id,
    state.name,
    t,
  );
  const device = resolveBuiltinDevice(
    state.plugin_id.backend,
    state.plugin_id.id,
    state.parameters,
  );

  return (
    <main className="plugin-editor-container">
      {transportError && <div role="alert" className="plugin-editor-transport-error" onClick={() => setTransportError(null)}>{transportError}</div>}
      {!device && <header className="plugin-editor-header">
        <div className="plugin-editor-identity">
          <span className="plugin-editor-backend-badge">
            {backendLabel}
          </span>
          <h1 className="plugin-editor-title">{displayName}</h1>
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
      </header>}

      {!isExactBuiltin(state.plugin_id.backend) && (
        <div className="plugin-editor-fallback-banner" role="status">
          <Icon name="info" size={16} />
          <span>{t("pluginEditor.fallbackNotice")}</span>
        </div>
      )}

      {errorMessage && (
        <div className="plugin-editor-error-banner" role="alert">
          <Icon name="alert" />
          <span className="plugin-editor-error-text">{errorMessage}</span>
          <CloseButton size="sm" className="notice-dismiss" label={t("pluginEditor.dismissError")} onClick={() => setErrorMessage(null)} />
        </div>
      )}

      <div className={`plugin-editor-body ${device ? "has-device" : ""}`}>
        {device ? (
          <BuiltinDeviceHost
            pluginId={state.plugin_id.id}
            instanceId={state.instance_id}
            sampleRate={state.sample_rate}
            noteRange={state.note_range}
            device={device}
            name={displayName}
            onClose={handleCloseWindow}
            enabled={state.enabled}
            powerPending={powerPending}
            onSetEnabled={setDeviceEnabled}
            parameters={state.parameters}
            onCommit={handleDeviceCommit}
            onPreview={handleDevicePreview}
            meterIntervalMs={meterIntervalMs}
            mediaSlots={state.media_slots ?? []}
            canLoadFiles={false}
            drumTrack={state.drum_track}
          />
        ) : state.parameters.length === 0 ? (
          <p className="plugin-editor-no-params">
            {t("pluginEditor.noParameters")}
          </p>
        ) : (
          <>
            {state.parameters.length > 6 && (
              <div className="plugin-editor-search-row">
                <div className="plugin-editor-search-wrapper">
                  <Icon name="search" size={14} />
                  <input
                    type="text"
                    className="plugin-editor-search-input"
                    value={searchQuery}
                    onChange={(e) => { setSearchQuery(e.target.value); setParameterPage(0); }}
                    placeholder={t("plugins.searchPlaceholder")}
                    aria-label={t("plugins.searchPlaceholder")}
                  />
                  {searchQuery && (
                    <button
                      type="button"
                      className="plugin-editor-search-clear"
                      onClick={() => { setSearchQuery(""); setParameterPage(0); }}
                      aria-label={t("plugins.clearSearch")}
                    >
                      <Icon name="close" size={12} />
                    </button>
                  )}
                </div>
                {searchQuery && (
                  <span className="plugin-editor-search-count">
                    {filteredParameters.length} / {state.parameters.length}
                  </span>
                )}
              </div>
            )}
            {pageCount > 1 && (
              <nav aria-label={t("pluginEditor.parameterPages")} className="plugin-editor-search-row">
                <button type="button" disabled={currentPage === 0} onClick={() => setParameterPage(currentPage - 1)}>{t("pluginEditor.previousPage")}</button>
                <span>{currentPage + 1} / {pageCount} · {filteredParameters.length}</span>
                <button type="button" disabled={currentPage + 1 >= pageCount} onClick={() => setParameterPage(currentPage + 1)}>{t("pluginEditor.nextPage")}</button>
              </nav>
            )}
            {filteredParameters.length === 0 ? (
              <p className="plugin-editor-no-params">{t("plugins.noMatch")}</p>
            ) : (
              <div className="plugin-editor-param-grid">
                {visibleParameters.map((param, visibleIndex) => {
                  const label = getParamDisplayName(
                    state.plugin_id.backend,
                    state.plugin_id.id,
                    param.id,
                    param.name,
                    t,
                    paramOrdinal.get(param.id) ?? (currentPage * 48 + visibleIndex + 1),
                  );
                  const cleanUnit = sanitizeUnit(param.unit);
                  const { step, format } = computeParamStepAndFormat(param);

                  // Known 0/1 choice parameters (preamp Mode) render as labelled choices; the backend value stays numeric.
                  const knownChoices = isExactBuiltin(state.plugin_id.backend)
                    ? KNOWN_CHOICES[`${state.plugin_id.id.replace(/^builtin:/, "")}:${param.id}`]
                    : undefined;
                  if (knownChoices) {
                    const selected = quantizeChoice(knownChoices, param.value);
                    return (
                      <div key={param.id} className="plugin-editor-param-item plugin-editor-choice-item">
                        <span className="plugin-editor-param-label">{label}</span>
                        <div className="synth-waveforms" role="radiogroup" aria-label={label}>
                          {knownChoices.map(choice => (
                            <button
                              key={choice.value}
                              type="button"
                              role="radio"
                              aria-checked={selected === choice.value}
                              className={selected === choice.value ? "active" : ""}
                              onClick={() => { if (selected !== choice.value) void handleParamCommit(param.id, choice.value); }}
                            >
                              {t(choice.labelKey)}
                            </button>
                          ))}
                        </div>
                      </div>
                    );
                  }

                  // Only exact built-in waveform parameters render as radio buttons
                  if (isExactBuiltin(state.plugin_id.backend) && param.id === "waveform") {
                    const currentWaveformIndex = Math.round(param.value);
                    return (
                      <div key={param.id} className="plugin-editor-param-item plugin-editor-waveform-item">
                        <span className="plugin-editor-param-label">{label}</span>
                        <div
                          className="synth-waveforms"
                          role="radiogroup"
                          aria-label={label}
                        >
                          {SYNTH_WAVEFORMS.map((waveform, wIndex) => {
                            const isSelected = currentWaveformIndex === wIndex;
                            return (
                              <button
                                key={waveform}
                                type="button"
                                role="radio"
                                aria-checked={isSelected}
                                className={isSelected ? "active" : ""}
                                onClick={() => void handleParamCommit(param.id, wIndex)}
                              >
                                {t(`synth.waveform.${waveform}`)}
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  }

                  return (
                    <div key={param.id} className="plugin-editor-param-item">
                      <EffectParamSlider
                        name={label}
                        paramId={param.id}
                        minimum={param.minimum}
                        maximum={param.maximum}
                        defaultValue={param.default_value}
                        value={param.value}
                        step={step}
                        format={format}
                        onCommit={handleParamCommit}
                        onPreview={isExactBuiltin(state.plugin_id.backend) ? handleDevicePreview : undefined}
                      />
                      {cleanUnit && (
                        <span className="plugin-editor-param-unit">{cleanUnit}</span>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </>
        )}
      </div>
    </main>
  );
}

export default PluginEditorPage;
