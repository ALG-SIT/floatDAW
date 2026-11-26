import { AudioLines, Braces, Pencil, Puzzle, Repeat2, Search, Settings, Sparkles } from "lucide-react";
import { SettingsFilter, SettingsGroup, SettingsRow, matchesSettings } from "./settings/SettingsRow";
import { AI_PROVIDERS, withAiProvider, type AiProviderId, type CredentialSource } from "../partnerProviders";
import { useEffect, useRef, useState } from "react";
import Knob from "./Knob";
import { ChatgptPlanSettings } from "./ChatgptPlanSettings";
import { invoke } from "@tauri-apps/api/core";
import type { AppSettings, InputDeviceInfo, OutputDeviceView, PluginCatalogEntry, PluginCatalogSnapshot } from "../types";
import { LANGUAGE_OPTIONS, useI18n } from "../i18n";
import type { Language } from "../i18n";
import { PluginsSettingsSection } from "./PluginsSettingsSection";
import { McpIntegrationsSection } from "./McpIntegrationsSection";
import { CloseButton } from "./CloseButton";
import PartnerMemorySettings from "./PartnerMemorySettings";
import { parseThemePreference } from "../theme";
import type { ThemePreference } from "../theme";
import { SNAP_MODES, type SnapMode } from "../arrangementEditing";
import { isPartnerBackend, readPartnerBackendPreference, subscribePartnerBackendPreference, writePartnerBackendPreference, type AcpSettingsController, type PartnerBackend } from "../acp";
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
const NAV = [
  { title: "hubS.app", tabs: ["general", "audio", "editing"] },
  { title: "hubS.assets", tabs: ["plugins", "library"] },
  { title: "hubS.ai", tabs: ["ai", "integrations"] },
] as const;
const PAGES = {
  general: { label: "settings.tabGeneral", icon: Settings, color: "#797981", rows: [["settings.language"], ["settings.theme", "hubS.themeHelp"], ["settings.terminology", "hubS.historyHelp"]], lead: "hubS.generalLead" },
  audio: { label: "settings.tabAudio", icon: AudioLines, color: "#bb554a", rows: [["settings.outputDevice"], ["settings.outputMode"], ["settings.outputChannel"], ["settings.defaultInput", "hubS.inputHelp"], ["settings.sampleRate"], ["settings.bufferSize", "hubS.bufferHelp"], ["settings.metronomeVolume"]], lead: "hubS.audioLead" },
  editing: { label: "settings.tabEditing", icon: Pencil, color: "#4779b8", rows: [["timeline.snap", "settings.editorSnapModeDescription"], ["timeline.follow", "settings.editorFollowPlayheadDescription"]], lead: "settings.editorPreferencesDescription" },
  plugins: { label: "settings.tabPlugins", icon: Puzzle, color: "#805db1", rows: [["plugins.scan"], ["plugins.vst3Paths", "plugins.clapPaths"]], lead: undefined },
  library: { label: "browser.loopLibrary", icon: Repeat2, color: "#387e62", rows: [["browser.loopFolders"], ["settings.loopAnalysis", "settings.loopAnalysisHelp"]], lead: undefined },
  ai: { label: "settings.tabAi", icon: Sparkles, color: "#af6345", rows: [], lead: undefined },
  integrations: { label: "hubS.integrations", icon: Braces, color: "#61758b", rows: [["mcp.title"], ["mcp.endpoint"], ["mcp.httpDescriptor"], ["mcp.stdioConfig"]], lead: undefined },
} as const;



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
  onChangeAi: (ai: AppSettings["ai"]) => void;
  onClose: () => void;
  initialTab?: SettingsTab;
  initialAiProvider?: AiProviderId;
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
  acpSettingsController?: AcpSettingsController | null;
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
  partnerBackend,
  onChangePartnerBackend,
  acpSettingsController,
}: SettingsModalProps) {
  const { t } = useI18n();
  const [selectedTab, setTab] = useState<SettingsTab>(initialTab === "acp" ? "ai" : initialTab ?? "general");
  const [query, setQuery] = useState("");
  const shownTabs = NAV.flatMap(group => group.tabs).filter(id => {
    const page = PAGES[id];
    return matchesSettings(query, t(page.label), page.lead ? t(page.lead) : undefined)
      || page.rows.some(row => matchesSettings(query, ...row.map(key => t(key))));
  });
  const tab = shownTabs.find(id => id === selectedTab) ?? shownTabs.at(0);
  const page = tab ? PAGES[tab] : null;
  const rowQuery = page && matchesSettings(query, t(page.label), page.lead ? t(page.lead) : undefined) ? "" : query;
  const contentRef = useRef<HTMLDivElement>(null);
  useEffect(() => { if (contentRef.current) contentRef.current.scrollTop = 0; }, [tab]);
  const [preferredPartnerBackend, setPreferredPartnerBackend] = useState(readPartnerBackendPreference);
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

  // AI related states
  const [previewProvider, setPreviewProvider] = useState(initialAiProvider);
  const savedAi = settings.ai ?? {
    provider: null,
    endpoint: null,
    model: null,
    timeout_seconds: null,
    jev_enabled: false,
    jev_endpoint: "https://api.typesafe.ai/v1/systemone",
    jev_model: "jev-latest",
    partner_reasoning: false,
  };
  const ai = previewProvider ? withAiProvider(savedAi, previewProvider) : savedAi;
  const changeAi: SettingsModalProps["onChangeAi"] = (next) => {
    setPreviewProvider(undefined);
    onChangeAi(next);
  };
  // Per-provider endpoint/model kept for the lifetime of this modal session, so switching providers and back is lossless.
  const providerMemoryRef = useRef<Partial<Record<AiProviderId, { endpoint: string; model: string }>>>({});
  const [secret, setSecret] = useState("");
  const [sessionOnly, setSessionOnly] = useState(false);
  const [secretSource, setSecretSource] = useState<CredentialSource>("missing");
  const [jevSecret, setJevSecret] = useState("");
  const [jevSessionOnly, setJevSessionOnly] = useState(false);
  const [jevSecretSource, setJevSecretSource] = useState<CredentialSource>("missing");
  const [models, setModels] = useState<string[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [testResult, setTestResult] = useState<string | null>(null);
  const [testError, setTestError] = useState<string | null>(null);
  // Only local servers have a user-chosen address; Gemini always uses Google's official endpoint.
  const usesLocalEndpoint = ai.provider === "ollama" || ai.provider === "lm_studio";

  useEffect(() => subscribeEditorPreferences(setEditorPreferences), []);
  useEffect(() => subscribePartnerBackendPreference(setPreferredPartnerBackend), []);
  const selectedPartnerBackend = partnerBackend ?? preferredPartnerBackend;

  const handleChangePartnerBackend = (backend: PartnerBackend) => {
    writePartnerBackendPreference(backend);
    setPreferredPartnerBackend(backend);
    onChangePartnerBackend?.(backend);
  };

  const checkSecret = async (provider: string | null) => {
    if (!provider || provider === "chatgpt_plan") {
      setSecretSource("missing");
      return;
    }
    try {
      setSecretSource(await invoke<CredentialSource>("ai_secret_source", { provider }));
    } catch {
      setSecretSource("missing");
    }
  };

  const checkJevSecret = async () => {
    try {
      setJevSecretSource(await invoke<CredentialSource>("jev_secret_source"));
    } catch {
      setJevSecretSource("missing");
    }
  };

  useEffect(() => {
    void checkSecret(ai.provider);
    void checkJevSecret();
  }, [ai.provider]);

  const handleSaveSecret = async () => {
    if (!ai.provider) return;
    try {
      await invoke("save_ai_secret", { provider: ai.provider, secret, sessionOnly });
      setSecret("");
      setTestResult(t("aiSettings.secretSaved"));
      setTestError(null);
      void checkSecret(ai.provider);
    } catch (err) {
      setTestError(t("aiSettings.requestFailed", { message: String(err).slice(0, 120) }));
      setTestResult(null);
    }
  };

  const handleDeleteSecret = async () => {
    if (!ai.provider) return;
    try {
      await invoke("delete_ai_secret", { provider: ai.provider });
      setTestResult(t("aiSettings.secretDeleted"));
      setTestError(null);
      void checkSecret(ai.provider);
    } catch (err) {
      setTestError(t("aiSettings.requestFailed", { message: String(err).slice(0, 120) }));
      setTestResult(null);
    }
  };

  const handleSaveJevSecret = async () => {
    try {
      await invoke("save_jev_secret", { secret: jevSecret, sessionOnly: jevSessionOnly });
      setJevSecret("");
      setTestResult(t("aiSettings.secretSaved"));
      setTestError(null);
      void checkJevSecret();
    } catch (err) {
      setTestError(t("aiSettings.requestFailed", { message: String(err).slice(0, 120) }));
      setTestResult(null);
    }
  };

  const handleDeleteJevSecret = async () => {
    try {
      await invoke("delete_jev_secret");
      setTestResult(t("aiSettings.secretDeleted"));
      setTestError(null);
      void checkJevSecret();
    } catch (err) {
      setTestError(t("aiSettings.requestFailed", { message: String(err).slice(0, 120) }));
      setTestResult(null);
    }
  };

  const handleFetchModels = async () => {
    if (!ai.provider) return;
    setModelsLoading(true);
    setTestResult(null);
    setTestError(null);
    try {
      const list = await invoke<{ id: string }[]>("list_ai_models", {
        provider: ai.provider,
        endpoint: usesLocalEndpoint ? ai.endpoint || null : null,
        timeoutSeconds: null,
      });
      const ids = list.map((m) => m.id);
      setModels(ids);
      if (ids.length > 0 && !ids.includes(ai.model ?? "")) {
        changeAi({ ...ai, model: ids[0] });
      }
      setTestResult(t("aiSettings.modelsLoaded", { count: ids.length }));
    } catch (err) {
      setTestError(t("aiSettings.requestFailed", { message: String(err).slice(0, 120) }));
    } finally {
      setModelsLoading(false);
    }
  };

  const handleTestConnection = async () => {
    if (!ai.provider) return;
    setTestResult(null);
    setTestError(null);
    try {
      await invoke<string>("test_ai_provider", {
        provider: ai.provider,
        endpoint: usesLocalEndpoint ? ai.endpoint || null : null,
        model: ai.model || null,
        timeoutSeconds: null,
      });
      setTestResult(t("aiSettings.connectionOk"));
    } catch (err) {
      setTestError(t("aiSettings.requestFailed", { message: String(err).slice(0, 120) }));
    }
  };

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
      event.stopPropagation();
      event.preventDefault();
      onClose();
      return;
    }
    if (event.key !== "Tab") return;
    const focusable = Array.from(dialogRef.current?.querySelectorAll<HTMLElement>("button:not(:disabled), select:not(:disabled), input:not(:disabled), [tabindex='0']") ?? []).filter(element => element.tabIndex >= 0);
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
    if (!shownTabs.length) return;
    const currentIndex = shownTabs.findIndex(id => id === tab);
    let nextIndex = -1;

    if (event.key === "ArrowRight" || event.key === "ArrowDown") {
      event.preventDefault();
      nextIndex = (currentIndex + 1) % shownTabs.length;
    } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
      event.preventDefault();
      nextIndex = (currentIndex - 1 + shownTabs.length) % shownTabs.length;
    } else if (event.key === "Home") {
      event.preventDefault();
      nextIndex = 0;
    } else if (event.key === "End") {
      event.preventDefault();
      nextIndex = shownTabs.length - 1;
    }

    if (nextIndex !== -1) {
      const nextTab = shownTabs[nextIndex];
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
        <div className="settings-modal-layout">
          <aside className="settings-sidebar">
            <h3 id="settings-dialog-title">{t("settings.title")}</h3>
            <label className="settings-search">
              <Search size={14} aria-hidden="true" />
              <input type="search" aria-label={t("hubS.settingsSearch")} placeholder={t("hubS.settingsSearch")}
                value={query} onChange={event => setQuery(event.target.value)} />
            </label>
            <div className="settings-tabs" role="tablist" aria-orientation="vertical"
              aria-label={t("settings.title")} onKeyDown={handleTabKeyDown}>
              {NAV.map(group => {
                const tabs = group.tabs.filter(id => shownTabs.includes(id));
                return tabs.length > 0 && <div key={group.title} role="group" aria-label={t(group.title)}>
                  <div className="settings-nav-heading" aria-hidden="true">{t(group.title)}</div>
                  {tabs.map(id => {
                    const { label, icon: Glyph, color } = PAGES[id];
                    const selected = tab === id;
                    return <button key={id} type="button" role="tab" data-tab={id} id={`settings-tab-${id}`}
                      aria-controls={`settings-${id}-panel`} aria-selected={selected}
                      tabIndex={selected ? 0 : -1} className={selected ? "active" : ""} onClick={() => setTab(id)}>
                      <span className="settings-nav-icon" style={{ backgroundColor: color }}><Glyph size={12} aria-hidden="true" /></span>
                      {t(label)}
                    </button>;
                  })}
                </div>;
              })}
            </div>
          </aside>
          <div ref={contentRef} className="settings-content" role="region" aria-label={t("settings.title")} tabIndex={0}>
            <header className="settings-page-header">
              <h2>{page ? t(page.label) : t("hubS.noSettings")}</h2>
              <CloseButton label={t("settings.close")} disabled={busy} onClick={onClose} />
            </header>
            {page?.lead && <p className="settings-page-lead">{t(page.lead)}</p>}
            <SettingsFilter.Provider value={rowQuery}>
        {tab === "general" && (
          <div className="settings-section" id="settings-general-panel" role="tabpanel" aria-labelledby="settings-tab-general">
            <SettingsGroup title={t("hubS.display")}>
            <SettingsRow label={t("settings.language")} htmlFor="settings-language">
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
            </SettingsRow>
            <SettingsRow label={t("settings.theme")} description={t("hubS.themeHelp")}>
              <div className="settings-segments" id="settings-theme" role="group" aria-label={t("settings.theme")}>
                {([ ["light", "settings.themeLight"], ["dark", "settings.themeDark"], ["system", "settings.themeSystem"] ] as const).map(([value, label]) => (
                  <button type="button" key={value} aria-pressed={parseThemePreference(settings.general.theme) === value}
                    onClick={() => onChangeTheme(value)}>{t(label)}</button>
                ))}
              </div>
            </SettingsRow>
            </SettingsGroup>
            <SettingsGroup title={t("hubS.history")}>
            <SettingsRow label={t("settings.terminology")} htmlFor="settings-terminology" description={t("hubS.historyHelp")} >
              <select id="settings-terminology" value={settings.general.terminology_mode} onChange={(event) => onChangeTerminology(event.target.value as "friendly" | "technical")}>
                <option value="friendly">{t("settings.terminologyFriendly")}</option>
                <option value="technical">{t("settings.terminologyTechnical")}</option>
              </select>
            </SettingsRow>
            </SettingsGroup>
          </div>
        )}

        {tab === "audio" && (
          <div className="settings-section" id="settings-audio-panel" role="tabpanel" aria-labelledby="settings-tab-audio">
            <SettingsGroup title={t("hubS.devices")}>
            <SettingsRow label={t("settings.outputDevice")} htmlFor="settings-output-device">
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
            </SettingsRow>
            <SettingsRow label={t("settings.outputMode")} htmlFor="settings-output-mode">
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
            </SettingsRow>
            <SettingsRow label={t("settings.outputChannel")} htmlFor="settings-output-channel">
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
            </SettingsRow>
            <SettingsRow label={t("settings.defaultInput")} htmlFor="settings-default-input" description={t("hubS.inputHelp")} >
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
            </SettingsRow>
            </SettingsGroup>
            <SettingsGroup title={t("hubS.processing")}>
            <SettingsRow label={`${t("settings.sampleRate")} (${t("settings.requested")})`} htmlFor="settings-sample-rate">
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
            </SettingsRow>
            <SettingsRow label={`${t("settings.bufferSize")} (${t("settings.requested")})`} htmlFor="settings-buffer-size" description={t("hubS.bufferHelp")} >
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
            </SettingsRow>
            <SettingsRow label={t("settings.metronomeVolume")}>
              <Knob label={t("settings.metronomeVolume")} value={audio.metronome_volume} min={0} max={1} step={0.01} defaultValue={1}
                disabled={busy} format={value => `${Math.round(value * 100)}%`}
                onChange={value => onChangeAudio({ ...audio, metronome_volume: value })} onCommit={() => {}} />
            </SettingsRow>
            </SettingsGroup>
            {actualSampleRate != null && actualBufferSize != null && !rowQuery && <p className="settings-actual">
              {t("settings.actual", { sampleRate: actualSampleRate, bufferSize: actualBufferSize })}
            </p>}
            <div className="export-actions">
              <button className="btn-confirm" disabled={busy} onClick={onApplyAudio}>
                {t("settings.applyAudio")}
              </button>
            </div>
          </div>
        )}

        {tab === "editing" && (
          <div className="settings-section" id="settings-editing-panel" role="tabpanel" aria-labelledby="settings-tab-editing">
            <SettingsGroup>
            <SettingsRow label={t("timeline.snap")} htmlFor="settings-editor-snap" description={t("settings.editorSnapModeDescription")} >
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
            </SettingsRow>
            <SettingsRow label={t("timeline.follow")} htmlFor="settings-follow-playhead" description={t("settings.editorFollowPlayheadDescription")}>
              <input
                id="settings-follow-playhead"
                type="checkbox"
                checked={editorPreferences.followPlayhead}
                onChange={(event) => setEditorPreferences(writeFollowPlayhead(event.target.checked))}
              />
            </SettingsRow>
            </SettingsGroup>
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
          <div className="settings-section" id="settings-library-panel" role="tabpanel" aria-labelledby="settings-tab-library">
            <SettingsGroup>
              <SettingsRow label={t("browser.loopFolders")} description={settings.library.loop_folders.length === 0 ? t("browser.noLoopFolders") : undefined}>
                <button type="button" disabled={busy} onClick={onAddLoopFolder}>{t("browser.addFolder")}</button>
              </SettingsRow>
              {matchesSettings(rowQuery, t("browser.loopFolders")) && <SettingsFilter.Provider value="">
                {settings.library.loop_folders.map(folder => <SettingsRow key={folder} label={folder}>
                  <button type="button" disabled={busy} onClick={() => onRemoveLoopFolder?.(folder)}>{t("browser.removeFolder")}</button>
                </SettingsRow>)}
              </SettingsFilter.Provider>}
            {onReanalyzeLoops && <LoopAnalysisSettings
              status={loopIndexStatus ?? null}
              hasFolders={settings.library.loop_folders.length > 0}
              disabled={busy === true}
              onPoll={onPollLoopIndex}
              onReanalyze={onReanalyzeLoops}
              onRescan={onRescanLoops}
            />}
            </SettingsGroup>
          </div>
        )}

        {/* Legacy ACP body is left to S3; this shell no longer selects it. */}
        {selectedTab === "acp" && (
          <div className="settings-section" id="settings-acp-panel" role="tabpanel">
            <div className="export-field">
              <label htmlFor="settings-acp-backend">{t("acp.backend")}</label>
              <select
                id="settings-acp-backend"
                value={selectedPartnerBackend}
                onChange={(event) => {
                  const backend = event.target.value;
                  if (isPartnerBackend(backend)) {
                    handleChangePartnerBackend(backend);
                  }
                }}
                disabled={busy}
              >
                <option value="builtin">{t("acp.builtin")}</option>
                <option value="codex">Codex ACP</option>
                <option value="claude">Claude ACP</option>
                <option value="antigravity">Antigravity ACP</option>
                <option value="opencode">OpenCode ACP</option>
              </select>
              {acpSettingsController?.agent === selectedPartnerBackend && acpSettingsController.model && (
                <label htmlFor="settings-acp-model">
                  <span>{t("acp.model")}</span>
                  <select
                    id="settings-acp-model"
                    value={acpSettingsController.model.current}
                    disabled={acpSettingsController.disabled}
                    onChange={(event) => acpSettingsController.setModel(event.target.value)}
                  >
                    {acpSettingsController.model.options.map((option) => (
                      <option key={option.value} value={option.value}>{option.group ? `${option.group} · ` : ""}{option.name}</option>
                    ))}
                  </select>
                </label>
              )}
              {acpSettingsController?.agent === selectedPartnerBackend && acpSettingsController.configs.map((config) => (
                <label key={config.id} htmlFor={`settings-acp-config-${config.id}`}>
                  <span>{config.name}</span>
                  <select
                    id={`settings-acp-config-${config.id}`}
                    value={config.current}
                    disabled={acpSettingsController.disabled}
                    onChange={(event) => acpSettingsController.setConfig(config.id, event.target.value)}
                  >
                    {config.options.map((option) => (
                      <option key={option.value} value={option.value}>{option.group ? `${option.group} · ` : ""}{option.name}</option>
                    ))}
                  </select>
                </label>
              ))}
              {selectedPartnerBackend !== "builtin" && (
                <small>
                  {t("acp.description", {
                    agent:
                      selectedPartnerBackend === "claude"
                        ? "Claude"
                        : selectedPartnerBackend === "antigravity"
                          ? "Antigravity"
                          : selectedPartnerBackend === "opencode"
                            ? "OpenCode"
                            : "Codex",
                  })}
                </small>
              )}
            </div>
          </div>
        )}

        {tab === "ai" && (
          <div className="settings-section" id="settings-ai-panel" role="tabpanel">
            <div className="export-field">
              <label htmlFor="settings-ai-provider">{t("aiSettings.provider")}</label>
              <select
                id="settings-ai-provider"
                value={ai.provider ?? ""}
                onChange={(e) => {
                  const val = AI_PROVIDERS.find(provider => provider.id === e.target.value)?.id ?? null;
                  const memory = providerMemoryRef.current;
                  // Remember the endpoint/model of the provider being left so switching back restores them.
                  if (ai.provider) {
                    memory[ai.provider] = { endpoint: ai.endpoint ?? "", model: ai.model ?? "" };
                  }
                  const remembered = val ? memory[val] : undefined;
                  const next = withAiProvider(ai, val);
                  changeAi(remembered ? { ...next, ...remembered } : next);
                }}
              >
                <option value="">{t("aiSettings.disabled")}</option>
                {AI_PROVIDERS.map(provider => <option key={provider.id} value={provider.id}>{provider.name}</option>)}
              </select>
            </div>

            {ai.provider && (
              <>
                {usesLocalEndpoint && (
                  <div className="export-field">
                    <label htmlFor="settings-ai-endpoint">{t("aiSettings.endpoint")}</label>
                    <input
                      id="settings-ai-endpoint"
                      type="text"
                      value={ai.endpoint ?? ""}
                      onChange={(e) => changeAi({ ...ai, endpoint: e.target.value })}
                      placeholder={ai.provider === "ollama" ? "http://127.0.0.1:11434" : "http://127.0.0.1:1234"}
                    />
                  </div>
                )}

                {ai.provider === "chatgpt_plan" && <ChatgptPlanSettings />}

                {/* A local Ollama server has no API authentication, so it needs no credential. */}
                {ai.provider !== "ollama" && ai.provider !== "chatgpt_plan" && (
                <div className="export-field">
                  <label htmlFor="settings-ai-secret">
                    {ai.provider === "gemini" ? t("aiSettings.apiKey") : t("aiSettings.bearerToken")}
                  </label>
                  <input
                    id="settings-ai-secret"
                    type="password"
                    value={secret}
                    onChange={(e) => setSecret(e.target.value)}
                    placeholder={secretSource !== "missing" ? t("aiSettings.secretRegistered") : t("aiSettings.secretPlaceholder")}
                  />
                  <div className="secret-actions">
                    <label>
                      <input
                        type="checkbox"
                        checked={sessionOnly}
                        onChange={(e) => setSessionOnly(e.target.checked)}
                      />
                      {t("aiSettings.sessionOnly")}
                    </label>
                    <button type="button" className="secondary" onClick={handleSaveSecret}>
                      {t("aiSettings.registerSecret")}
                    </button>
                    {secretSource !== "missing" && secretSource !== "development_env" && (
                      <button type="button" className="secondary danger" onClick={handleDeleteSecret}>
                        {t("aiSettings.deleteSecret")}
                      </button>
                    )}
                  </div>
                </div>
                )}

                <div className="export-field">
                  <label htmlFor="settings-ai-model">{t("aiSettings.model")}</label>
                  <div style={{ display: "flex", gap: "8px" }}>
                    <input
                      id="settings-ai-model"
                      type="text"
                      style={{ flex: 1 }}
                      value={ai.model ?? ""}
                      onChange={(e) => changeAi({ ...ai, model: e.target.value })}
                      placeholder={t("aiSettings.modelPlaceholder")}
                    />
                    <button type="button" className="secondary" disabled={modelsLoading} onClick={handleFetchModels}>
                      {modelsLoading ? t("aiSettings.fetching") : t("aiSettings.fetchModels")}
                    </button>
                  </div>
                  {models.length > 0 && (
                    <select
                      style={{ marginTop: "6px" }}
                      value={ai.model ?? ""}
                      onChange={(e) => changeAi({ ...ai, model: e.target.value })}
                    >
                      {models.map(m => (
                        <option key={m} value={m}>{m}</option>
                      ))}
                    </select>
                  )}
                  <small>{t("aiSettings.modelCapabilityCaveat")}</small>
                </div>

                <label className="settings-check-row">
                  <input
                    type="checkbox"
                    checked={ai.partner_reasoning}
                    onChange={(e) => changeAi({ ...ai, partner_reasoning: e.target.checked })}
                  />
                  <span>
                    <strong>{t("aiSettings.partnerReasoningTitle")}</strong>
                    <small>{t("aiSettings.partnerReasoningBody")}</small>
                  </span>
                </label>

                <fieldset className="ai-routing-settings">
                  <legend>Jev</legend>
                  <label className="settings-check-row">
                    <input
                      type="checkbox"
                      checked={ai.jev_enabled}
                      onChange={(e) => changeAi({ ...ai, jev_enabled: e.target.checked })}
                    />
                    <span>
                      <strong>{t("aiSettings.jevRoutingTitle")}</strong>
                      <small>{t("aiSettings.jevRoutingBody")}</small>
                    </span>
                  </label>

                  {ai.jev_enabled && (
                    <>
                      <div className="export-field">
                        <label htmlFor="settings-jev-model">Jev {t("aiSettings.model")}</label>
                        <input
                          id="settings-jev-model"
                          type="text"
                          value={ai.jev_model}
                          onChange={(e) => changeAi({ ...ai, jev_model: e.target.value })}
                        />
                      </div>
                      <div className="export-field">
                        <label htmlFor="settings-jev-secret">Jev {t("aiSettings.apiKey")}</label>
                        <input
                          id="settings-jev-secret"
                          type="password"
                          value={jevSecret}
                          onChange={(e) => setJevSecret(e.target.value)}
                          placeholder={jevSecretSource !== "missing" ? t("aiSettings.secretRegistered") : t("aiSettings.secretPlaceholder")}
                        />
                        {jevSecretSource === "development_env" && (
                          <small>FLOAT_JEV_API_KEY (.env)</small>
                        )}
                        <div className="secret-actions">
                          <label>
                            <input type="checkbox" checked={jevSessionOnly} onChange={(e) => setJevSessionOnly(e.target.checked)} />
                            {t("aiSettings.sessionOnly")}
                          </label>
                          <button type="button" className="secondary" onClick={handleSaveJevSecret} disabled={!jevSecret.trim()}>
                            {t("aiSettings.registerSecret")}
                          </button>
                          {jevSecretSource !== "missing" && jevSecretSource !== "development_env" && (
                            <button type="button" className="secondary danger" onClick={handleDeleteJevSecret}>
                              {t("aiSettings.deleteSecret")}
                            </button>
                          )}
                        </div>
                      </div>
                    </>
                  )}
                </fieldset>

                <div style={{ marginTop: "12px", display: "flex", gap: "8px" }}>
                  <button type="button" className="secondary" onClick={handleTestConnection}>
                    {t("aiSettings.testConnection")}
                  </button>
                </div>
              </>
            )}
            <PartnerMemorySettings />
          </div>
        )}

            </SettingsFilter.Provider>
        <div className="settings-feedback">
          {testError || error ? <p className="export-error" role="alert">{testError || error}</p>
            : <p className="settings-notice" role="status">{testResult || notice || ""}</p>}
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
    <SettingsRow label={t("settings.loopAnalysis")} description={t("settings.loopAnalysisHelp")}>
      <div className="settings-loop-analysis">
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
    </SettingsRow>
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
