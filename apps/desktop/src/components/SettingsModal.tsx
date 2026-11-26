import { DEFAULT_AI, type SetupTarget } from "../partnerProviders";
import { AiPartnerSettingsPage } from "./settings/AiPartnerSettingsPage";
import { useEffect, useRef, useState } from "react";
import Knob from "./Knob";
import { invoke } from "@tauri-apps/api/core";
import type { AppSettings, InputDeviceInfo, OutputDeviceView, PluginCatalogEntry, PluginCatalogSnapshot } from "../types";
import { LANGUAGE_OPTIONS, useI18n } from "../i18n";
import type { Language } from "../i18n";
import { PluginsSettingsSection } from "./PluginsSettingsSection";
import { McpIntegrationsSection } from "./McpIntegrationsSection";
import { CloseButton } from "./CloseButton";
import { parseThemePreference } from "../theme";
import type { ThemePreference } from "../theme";
import { SNAP_MODES, type SnapMode } from "../arrangementEditing";
import type { AcpAgent, PartnerBackend } from "../acp";
import {
  readEditorPreferences,
  subscribeEditorPreferences,
  writeFollowPlayhead,
  writeSnapMode,
} from "../editorPreferences";
import "./settings-modal.css";
import type { LoopLibraryIndexStatus } from "./LoopLibrary";

const SAMPLE_RATES = [44100, 48000, 96000] as const;
const BUFFER_SIZES = [64, 128, 256, 512, 1024, 2048] as const;
const TABS: SettingsTab[] = ["general", "audio", "editing", "plugins", "ai", "integrations", "library"];



export type SettingsTab = "general" | "editing" | "audio" | "plugins" | "ai" | "integrations" | "library" | "acp";



export interface SettingsModalProps {
  settings: AppSettings;
  outputDevices: OutputDeviceView[];
  inputDevices: InputDeviceInfo[];
  actualSampleRate?: number | null;
  actualBufferSize?: number | null;
  busy?: boolean;
  notice?: string | null;
  error?: string | null;
  onChangeLanguage: (language: Language) => void;
  onChangeTerminology: (mode: "friendly" | "technical") => void;
  onChangeTheme: (theme: ThemePreference) => void;
  onChangeAudio: (audio: AppSettings["audio"]) => void;
  onApplyAudio: () => void;
  onChangeAi: (ai: AppSettings["ai"]) => Promise<boolean> | void;
  onClose: () => void;
  initialTab?: SettingsTab;
  initialAiProvider?: SetupTarget;
  onInsertPlugin?: (plugin: PluginCatalogEntry) => void;
  onPluginCatalogChange?: (catalog: PluginCatalogSnapshot) => void;
  onPluginScanStarted?: () => void;
  onAddLoopFolder?: () => void;
  onRemoveLoopFolder?: (folder: string) => void;
  /** Shared loop index status; the dialog refreshes it while the Loop library tab is open. */
  loopIndexStatus?: LoopLibraryIndexStatus | null;
  onPollLoopIndex?: () => Promise<LoopLibraryIndexStatus>;
  onReanalyzeLoops?: () => Promise<void>;
  onRescanLoops?: () => Promise<void>;
  partnerBackend?: PartnerBackend;
  onChangePartnerBackend?: (backend: PartnerBackend) => void;
  connectedAgents?: Partial<Record<AcpAgent, boolean>>;
}

/** App-level settings dialog for general, editing, audio, plugin, integration, and AI settings. */
export default function SettingsModal({
  settings,
  outputDevices,
  inputDevices,
  actualSampleRate,
  actualBufferSize,
  busy,
  notice,
  error,
  onChangeLanguage,
  onChangeTerminology,
  onChangeTheme,
  onChangeAudio,
  onApplyAudio,
  onChangeAi,
  onClose,
  initialTab,
  initialAiProvider,
  onInsertPlugin,
  onPluginCatalogChange,
  onPluginScanStarted,
  onAddLoopFolder,
  onRemoveLoopFolder,
  loopIndexStatus,
  onPollLoopIndex,
  onReanalyzeLoops,
  onRescanLoops,
  onChangePartnerBackend,
  connectedAgents,
}: SettingsModalProps) {
  const { t } = useI18n();
  const [tab, setTab] = useState<SettingsTab>(initialTab === "acp" ? "ai" : initialTab ?? "general");
  const [editorPreferences, setEditorPreferences] = useState(readEditorPreferences);
  const audio = settings.audio;
  const selectedOutput = audio.output_device === null
    ? outputDevices.find((device) => device.is_default_output)
    : outputDevices.find((device) => device.id === audio.output_device);
  const outputChannels = selectedOutput?.max_output_channels ?? 0;
  const outputMode = audio.master_output?.mode ?? "stereo";
  const channelCount = Math.max(0, outputChannels - (outputMode === "stereo" ? 1 : 0));
  const currentChannel = audio.master_output?.first_channel ?? 1;
  const dialogRef = useRef<HTMLDivElement>(null);

  useEffect(() => subscribeEditorPreferences(setEditorPreferences), []);

  const previousFocusRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!previousFocusRef.current && document.activeElement && !dialogRef.current?.contains(document.activeElement)) {
      previousFocusRef.current = document.activeElement as HTMLElement;
    }

    const activeTabButton = dialogRef.current?.querySelector<HTMLElement>(
      "button[role='tab'][aria-selected='true']",
    );
    (activeTabButton ?? dialogRef.current?.querySelector<HTMLElement>("button, select, input"))?.focus();

    return () => {
      previousFocusRef.current?.focus();
    };
  }, []);

  const containFocus = (event: React.KeyboardEvent) => {
    if (event.key === "Escape" && !busy) {
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    if (event.key !== "Tab") return;
    const focusable = Array.from(dialogRef.current?.querySelectorAll<HTMLElement>("button:not(:disabled), select:not(:disabled), input:not(:disabled), [tabindex='0']") ?? []);
    if (focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  const handleTabKeyDown = (event: React.KeyboardEvent) => {
    const currentIndex = TABS.indexOf(tab);
    let nextIndex = -1;

    if (event.key === "ArrowRight" || event.key === "ArrowDown") {
      event.preventDefault();
      nextIndex = (currentIndex + 1) % TABS.length;
    } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
      event.preventDefault();
      nextIndex = (currentIndex - 1 + TABS.length) % TABS.length;
    } else if (event.key === "Home") {
      event.preventDefault();
      nextIndex = 0;
    } else if (event.key === "End") {
      event.preventDefault();
      nextIndex = TABS.length - 1;
    }

    if (nextIndex !== -1) {
      const nextTab = TABS[nextIndex];
      setTab(nextTab);
      const tabButton = dialogRef.current?.querySelector<HTMLButtonElement>(
        `button[data-tab='${nextTab}']`,
      );
      tabButton?.focus();
    }
  };

  return (
    <div className="export-dialog-backdrop" onClick={() => !busy && onClose()}>
      <div
        ref={dialogRef}
        className="export-dialog-content settings-dialog settings-modal-shell"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-dialog-title"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={containFocus}
      >
        <div className="modal-header export-dialog-header">
          <h3 id="settings-dialog-title">{t("settings.title")}</h3>
          <CloseButton label={t("settings.close")} disabled={busy} onClick={onClose} />
        </div>
        <div className="settings-modal-layout">
        <div
          className="settings-tabs"
          role="tablist"
          aria-label={t("settings.title")}
          onKeyDown={handleTabKeyDown}
        >
          <button
            role="tab"
            data-tab="general"
            aria-selected={tab === "general"}
            aria-controls="settings-general-panel"
            className={tab === "general" ? "active" : ""}
            onClick={() => setTab("general")}
          >
            {t("settings.tabGeneral")}
          </button>
          <button
            role="tab"
            data-tab="audio"
            aria-selected={tab === "audio"}
            aria-controls="settings-audio-panel"
            className={tab === "audio" ? "active" : ""}
            onClick={() => setTab("audio")}
          >
            {t("settings.tabAudio")}
          </button>
          <button
            role="tab"
            data-tab="editing"
            aria-selected={tab === "editing"}
            aria-controls="settings-editing-panel"
            className={tab === "editing" ? "active" : ""}
            onClick={() => setTab("editing")}
          >
            {t("settings.tabEditing")}
          </button>
          <button
            role="tab"
            data-tab="plugins"
            aria-selected={tab === "plugins"}
            aria-controls="settings-plugins-panel"
            className={tab === "plugins" ? "active" : ""}
            onClick={() => setTab("plugins")}
          >
            {t("settings.tabPlugins")}
          </button>
          <button
            role="tab"
            data-tab="ai"
            aria-selected={tab === "ai"}
            aria-controls="settings-ai-panel"
            className={tab === "ai" ? "active" : ""}
            onClick={() => setTab("ai")}
          >
            {t("settings.tabAi")}
          </button>
          <button
            role="tab"
            data-tab="integrations"
            aria-selected={tab === "integrations"}
            aria-controls="settings-integrations-panel"
            className={tab === "integrations" ? "active" : ""}
            onClick={() => setTab("integrations")}
          >
            {t("settings.tabIntegrations")}
          </button>
          <button
            role="tab"
            data-tab="library"
            aria-selected={tab === "library"}
            aria-controls="settings-library-panel"
            className={tab === "library" ? "active" : ""}
            onClick={() => setTab("library")}
          >
            {t("browser.loopLibrary")}
          </button>
        </div>

        <div className="settings-content" role="region" aria-label={t("settings.title")} tabIndex={0}>
        {tab === "general" && (
          <div className="settings-section" id="settings-general-panel" role="tabpanel">
            <div className="export-field">
              <label htmlFor="settings-language">{t("settings.language")}</label>
              <select
                id="settings-language"
                value={settings.general.language}
                onChange={(e) => onChangeLanguage(e.target.value as Language)}
              >
                {LANGUAGE_OPTIONS.map((option) => (
                  <option key={option.code} value={option.code} lang={option.code}>
                    {option.nativeName}
                  </option>
                ))}
              </select>
            </div>
            <div className="export-field">
              <label htmlFor="settings-terminology">{t("settings.terminology")}</label>
              <select id="settings-terminology" value={settings.general.terminology_mode} onChange={(event) => onChangeTerminology(event.target.value as "friendly" | "technical")}>
                <option value="friendly">{t("settings.terminologyFriendly")}</option>
                <option value="technical">{t("settings.terminologyTechnical")}</option>
              </select>
            </div>
            <div className="export-field">
              <label htmlFor="settings-theme">{t("settings.theme")}</label>
              <select
                id="settings-theme"
                value={parseThemePreference(settings.general.theme)}
                onChange={(event) => onChangeTheme(parseThemePreference(event.target.value))}
              >
                <option value="system">{t("settings.themeSystem")}</option>
                <option value="light">{t("settings.themeLight")}</option>
                <option value="dark">{t("settings.themeDark")}</option>
              </select>
            </div>
          </div>
        )}

        {tab === "audio" && (
          <div className="settings-section" id="settings-audio-panel" role="tabpanel">
            <div className="export-field">
              <label htmlFor="settings-output-device">{t("settings.outputDevice")}</label>
              <select
                id="settings-output-device"
                value={audio.output_device ?? ""}
                onChange={(e) => {
                  const id = e.target.value || null;
                  const device = id === null ? outputDevices.find((d) => d.is_default_output) : outputDevices.find((d) => d.id === id);
                  const mode = device?.max_output_channels === 1 ? "mono" : outputMode;
                  onChangeAudio({ ...audio, output_device: id, master_output: { mode, first_channel: 1 } });
                }}
              >
                <option value="">{t("settings.systemDefault")}</option>
                {outputDevices.map((device) => (
                  <option key={device.id} value={device.id}>
                    {device.name}
                    {device.is_default_output ? ` (${t("settings.defaultDevice")})` : ""}
                  </option>
                ))}
              </select>
            </div>
            <div className="export-field">
              <label htmlFor="settings-output-mode">{t("settings.outputMode")}</label>
              <select
                id="settings-output-mode"
                value={outputMode}
                onChange={(e) => {
                  const mode = e.target.value === "mono" ? "mono" : "stereo";
                  onChangeAudio({ ...audio, master_output: {
                    mode,
                    first_channel: currentChannel <= outputChannels - (mode === "stereo" ? 1 : 0) ? currentChannel : 1,
                  } });
                }}
              >
                <option value="stereo" disabled={outputChannels === 1}>{t("settings.outputModeStereo")}</option>
                <option value="mono">{t("settings.outputModeMono")}</option>
              </select>
            </div>
            <div className="export-field">
              <label htmlFor="settings-output-channel">{t("settings.outputChannel")}</label>
              <select
                id="settings-output-channel"
                disabled={channelCount === 0}
                value={currentChannel <= channelCount && currentChannel >= 1 ? currentChannel : ""}
                onChange={(e) => {
                  const channel = Number(e.target.value);
                  if (Number.isInteger(channel) && channel >= 1 && channel <= channelCount) {
                    onChangeAudio({ ...audio, master_output: { mode: outputMode, first_channel: channel } });
                  }
                }}
              >
                {(currentChannel > channelCount || currentChannel < 1) && <option value="" disabled>—</option>}
                {Array.from({ length: channelCount }, (_, index) => index + 1).map((channel) => (
                  <option key={channel} value={channel}>{outputMode === "stereo" ? `${channel}–${channel + 1}` : channel}</option>
                ))}
              </select>
            </div>
            <div className="export-field">
              <label htmlFor="settings-sample-rate">
                {t("settings.sampleRate")} ({t("settings.requested")})
              </label>
              <select
                id="settings-sample-rate"
                value={audio.sample_rate ?? ""}
                onChange={(e) =>
                  onChangeAudio({
                    ...audio,
                    sample_rate: e.target.value === "" ? null : Number(e.target.value),
                  })
                }
              >
                <option value="">{t("settings.projectSampleRate")}</option>
                {SAMPLE_RATES.map((rate) => (
                  <option key={rate} value={rate}>
                    {(rate / 1000).toFixed(1)} kHz
                  </option>
                ))}
              </select>
            </div>
            <div className="export-field">
              <label htmlFor="settings-buffer-size">
                {t("settings.bufferSize")} ({t("settings.requested")})
              </label>
              <select
                id="settings-buffer-size"
                value={audio.buffer_size ?? ""}
                onChange={(e) =>
                  onChangeAudio({
                    ...audio,
                    buffer_size: e.target.value === "" ? null : Number(e.target.value),
                  })
                }
              >
                <option value="">{t("settings.systemDefault")}</option>
                {BUFFER_SIZES.map((size) => (
                  <option key={size} value={size}>
                    {size}
                  </option>
                ))}
              </select>
            </div>
            <p className="settings-actual">
              {actualSampleRate != null && actualBufferSize != null
                ? t("settings.actual", { sampleRate: actualSampleRate, bufferSize: actualBufferSize })
                : t("settings.actualUnknown")}
            </p>
            <div className="export-field">
              <label htmlFor="settings-default-input">{t("settings.defaultInput")}</label>
              <select
                id="settings-default-input"
                value={audio.default_input_device ?? ""}
                onChange={(e) =>
                  onChangeAudio({
                    ...audio,
                    default_input_device: e.target.value === "" ? null : e.target.value,
                  })
                }
              >
                <option value="">{t("settings.systemDefault")}</option>
                {inputDevices.filter((device) => device.id !== "midi-inject" && !device.id.startsWith("file:")).map((device) => (
                  <option key={device.id} value={device.id}>
                    {device.name}
                  </option>
                ))}
              </select>
            </div>
            <div className="settings-knob-field">
              <span>{t("settings.metronomeVolume")}</span>
              <Knob label={t("settings.metronomeVolume")} value={audio.metronome_volume} min={0} max={1} step={0.01} defaultValue={1}
                disabled={busy} format={value => `${Math.round(value * 100)}%`}
                onChange={value => onChangeAudio({ ...audio, metronome_volume: value })} onCommit={() => {}} />
            </div>
            <div className="export-actions">
              <button className="btn-confirm" disabled={busy} onClick={onApplyAudio}>
                {t("settings.applyAudio")}
              </button>
            </div>
          </div>
        )}

        {tab === "editing" && (
          <div className="settings-section" id="settings-editing-panel" role="tabpanel">
            <p className="settings-hint">{t("settings.editorPreferencesDescription")}</p>
            <div className="export-field">
              <label htmlFor="settings-editor-snap">{t("timeline.snap")}</label>
              <select
                id="settings-editor-snap"
                value={editorPreferences.snapMode}
                onChange={(event) => setEditorPreferences(writeSnapMode(event.target.value as SnapMode))}
              >
                {SNAP_MODES.map((mode) => (
                  <option key={mode} value={mode}>
                    {mode === "off" ? t("timeline.snapOff")
                      : mode === "bar" ? t("timeline.snapBar")
                        : mode === "beat" ? t("timeline.snapBeat")
                          : mode === "auto" ? t("timeline.snapAuto") : mode}
                  </option>
                ))}
              </select>
              <small>{t("settings.editorSnapModeDescription")}</small>
            </div>
            <label className="settings-check-row settings-editor-toggle" htmlFor="settings-follow-playhead">
              <span>
                {t("timeline.follow")}
                <small>{t("settings.editorFollowPlayheadDescription")}</small>
              </span>
              <input
                id="settings-follow-playhead"
                type="checkbox"
                checked={editorPreferences.followPlayhead}
                onChange={(event) => setEditorPreferences(writeFollowPlayhead(event.target.checked))}
              />
            </label>
          </div>
        )}

        {tab === "plugins" && (
          <PluginsSettingsSection
            settings={settings}
            onInsertPlugin={onInsertPlugin}
            onPluginCatalogChange={onPluginCatalogChange}
            onPluginScanStarted={onPluginScanStarted}
          />
        )}

        {tab === "integrations" && <McpIntegrationsSection />}

        {tab === "library" && (
          <div className="settings-section" id="settings-library-panel" role="tabpanel">
            <div className="export-field">
              <label>{t("browser.loopFolders")}</label>
              {settings.library.loop_folders.length === 0 && <small>{t("browser.noLoopFolders")}</small>}
              <div className="settings-library-folders">
                {settings.library.loop_folders.map((folder) => (
                  <div className="loop-library-folder-row" key={folder}>
                    <span title={folder}>{folder.split(/[\\/]/).filter(Boolean).at(-1) || folder}</span>
                    <button type="button" disabled={busy} onClick={() => onRemoveLoopFolder?.(folder)}>
                      {t("browser.removeFolder")}
                    </button>
                  </div>
                ))}
              </div>
              <button type="button" disabled={busy} onClick={onAddLoopFolder}>{t("browser.addFolder")}</button>
            </div>
            {onReanalyzeLoops && <LoopAnalysisSettings
              status={loopIndexStatus ?? null}
              hasFolders={settings.library.loop_folders.length > 0}
              disabled={busy === true}
              onPoll={onPollLoopIndex}
              onReanalyze={onReanalyzeLoops}
              onRescan={onRescanLoops}
            />}
          </div>
        )}

        {tab === "ai" && <AiPartnerSettingsPage ai={settings.ai ?? DEFAULT_AI} initial={initialAiProvider ?? (initialTab === "acp" ? "acp" : undefined)}
          onSave={onChangeAi} agents={connectedAgents} onConnectAgent={onChangePartnerBackend} />}

        <div className="settings-feedback">
          {error ? <p className="export-error" role="alert">{error}</p>
            : <p className="settings-notice" role="status">{notice || ""}</p>}
        </div>
        </div>
        </div>
      </div>
    </div>
  );
}

/** Shows how far loop analysis has got and lets the user run it again from scratch. */
function LoopAnalysisSettings({ status, hasFolders, disabled, onPoll, onReanalyze, onRescan }: {
  status: LoopLibraryIndexStatus | null;
  hasFolders: boolean;
  disabled: boolean;
  onPoll?: () => Promise<LoopLibraryIndexStatus>;
  onReanalyze: () => Promise<void>;
  onRescan?: () => Promise<void>;
}) {
  const { t } = useI18n();
  const [requesting, setRequesting] = useState(false);
  const [failed, setFailed] = useState<"reanalyze" | "rescan" | null>(null);
  const run = async (action: "reanalyze" | "rescan", request: () => Promise<void>) => {
    setRequesting(true);
    setFailed(null);
    try { await request(); } catch { setFailed(action); } finally { setRequesting(false); }
  };
  const indexing = status?.indexing === true;
  // Poll only while there is something to watch; an idle, known status needs no extra IPC.
  const needsPoll = status === null || indexing;
  useEffect(() => {
    if (!onPoll || !needsPoll) return;
    let cancelled = false;
    let timeout: number | undefined;
    const poll = async () => {
      let next: LoopLibraryIndexStatus | null = null;
      try { next = await onPoll(); } catch { /* the status line keeps the last known value */ }
      if (!cancelled) timeout = window.setTimeout(() => void poll(), next?.indexing ? 1500 : 10_000);
    };
    void poll();
    return () => { cancelled = true; window.clearTimeout(timeout); };
  }, [onPoll, needsPoll]);
  const progress = status?.vectorization;
  const phaseTotal = progress?.phase_total ?? progress?.total ?? 0;
  const phaseDone = Math.min(phaseTotal, progress?.phase_done ?? progress?.processed ?? 0);
  const percent = phaseTotal > 0 ? Math.floor((phaseDone / phaseTotal) * 100) : 0;
  const summary = indexing && progress
    ? progress.phase === "analyzing"
      ? t("browser.loopIndexAnalyzing", { done: phaseDone, total: phaseTotal, percent })
      : progress.phase === "tagging"
        ? t("browser.loopIndexTagging", { done: phaseDone, total: phaseTotal, percent })
        : t("browser.vectorizationProgress", { processed: phaseDone, total: phaseTotal, percent })
    : status ? t("settings.loopAnalysisSummary", { total: status.total, embedded: status.embedded }) : "";
  return (
    <div className="export-field settings-loop-analysis">
      <label>{t("settings.loopAnalysis")}</label>
      <small>{t("settings.loopAnalysisHelp")}</small>
      <EmbeddingModelDownload />
      {summary && <span className="settings-loop-analysis-status" role="status" aria-live="polite">{summary}</span>}
      {indexing && phaseTotal > 0 && <progress max={phaseTotal} value={phaseDone} aria-label={t("browser.vectorizationLabel")} />}
      {failed && <small role="alert" className="settings-loop-analysis-error">{t(failed === "rescan" ? "settings.loopRescanFailed" : "settings.loopReanalyzeFailed")}</small>}
      <div className="settings-loop-analysis-actions">
        {onRescan && <button
          type="button"
          disabled={disabled || requesting || indexing || !hasFolders}
          onClick={() => void run("rescan", onRescan)}
        >{t("settings.loopRescan")}</button>}
        <button
          type="button"
          disabled={disabled || requesting || indexing || !hasFolders}
          onClick={() => void run("reanalyze", onReanalyze)}
        >{indexing ? t("settings.loopReanalyzeRunning") : t("settings.loopReanalyze")}</button>
      </div>
    </div>
  );
}

interface EmbeddingModelStatus {
  installed: boolean;
  downloadable: boolean;
  downloading: boolean;
  downloaded_bytes: number;
  total_bytes: number;
  error: string | null;
}

/** A fresh install has no sound-search model; offers to download it and shows the progress. */
export function EmbeddingModelDownload() {
  const { t } = useI18n();
  const [status, setStatus] = useState<EmbeddingModelStatus | null>(null);
  const [startFailed, setStartFailed] = useState(false);
  const downloading = status?.downloading === true;
  useEffect(() => {
    let cancelled = false;
    let timeout: number | undefined;
    const poll = async () => {
      let next: EmbeddingModelStatus | null = null;
      try { next = await invoke<EmbeddingModelStatus>("get_embedding_model_status"); } catch { /* hidden until the backend answers */ }
      if (cancelled) return;
      if (next) setStatus(next);
      if (next?.downloading) timeout = window.setTimeout(() => void poll(), 1000);
    };
    void poll();
    return () => { cancelled = true; window.clearTimeout(timeout); };
  }, [downloading]);
  if (!status || status.installed || (!status.downloadable && !downloading)) return null;
  const gigabytes = (bytes: number) => (bytes / 1e9).toFixed(2);
  const start = async () => {
    setStartFailed(false);
    try { setStatus(await invoke<EmbeddingModelStatus>("download_embedding_model")); } catch { setStartFailed(true); }
  };
  return (
    <div className="settings-model-download">
      {downloading
        ? <>
          <span className="settings-loop-analysis-status" role="status" aria-live="polite">
            {t("settings.soundModelDownloading", { done: gigabytes(status.downloaded_bytes), total: gigabytes(status.total_bytes) })}
          </span>
          <progress max={status.total_bytes} value={status.downloaded_bytes} aria-label={t("settings.soundModelDownloadLabel")} />
        </>
        : <>
          <small>{t("settings.soundModelMissing", { size: gigabytes(status.total_bytes) })}</small>
          {(status.error || startFailed) && <small role="alert" className="settings-loop-analysis-error">{t("settings.soundModelDownloadFailed")}</small>}
          <button type="button" onClick={() => void start()}>
            {t(status.error || startFailed ? "settings.soundModelRetry" : "settings.soundModelDownload")}
          </button>
        </>}
    </div>
  );
}
