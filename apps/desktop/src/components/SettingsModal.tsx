import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { AppSettings, InputDeviceInfo, OutputDeviceView } from "../types";
import { useI18n } from "../i18n";
import type { Language } from "../i18n";

const SAMPLE_RATES = [44100, 48000, 96000] as const;
const BUFFER_SIZES = [64, 128, 256, 512, 1024, 2048] as const;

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
  onChangeAudio: (audio: AppSettings["audio"]) => void;
  onApplyAudio: () => void;
  onChangeAi: (ai: AppSettings["ai"]) => void;
  onClose: () => void;
  initialTab?: "general" | "audio" | "ai";
}

/** App-level settings dialog: General (language) and Audio (device/rates). */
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
  onChangeAudio,
  onApplyAudio,
  onChangeAi,
  onClose,
  initialTab,
}: SettingsModalProps) {
  const { t } = useI18n();
  const [tab, setTab] = useState<"general" | "audio" | "ai">(initialTab ?? "general");
  const audio = settings.audio;
  const dialogRef = useRef<HTMLDivElement>(null);

  // AI related states
  const ai = settings.ai ?? { provider: null, endpoint: null, model: null, timeout_seconds: 30, cloud_consent: false };
  const [secret, setSecret] = useState("");
  const [sessionOnly, setSessionOnly] = useState(false);
  const [hasSecret, setHasSecret] = useState(false);
  const [models, setModels] = useState<string[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [testResult, setTestResult] = useState<string | null>(null);
  const [testError, setTestError] = useState<string | null>(null);

  const checkSecret = async (provider: string | null) => {
    if (!provider) {
      setHasSecret(false);
      return;
    }
    try {
      const active = await invoke<boolean>("has_ai_secret", { provider });
      setHasSecret(active);
    } catch {
      setHasSecret(false);
    }
  };

  useEffect(() => {
    void checkSecret(ai.provider);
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

  const handleFetchModels = async () => {
    if (!ai.provider) return;
    setModelsLoading(true);
    setTestResult(null);
    setTestError(null);
    try {
      const list = await invoke<{ id: string }[]>("list_ai_models", {
        provider: ai.provider,
        endpoint: ai.endpoint || null,
        timeoutSeconds: ai.timeout_seconds || null,
      });
      const ids = list.map((m) => m.id);
      setModels(ids);
      if (ids.length > 0 && !ids.includes(ai.model ?? "")) {
        onChangeAi({ ...ai, model: ids[0] });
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
        endpoint: ai.endpoint || null,
        model: ai.model || null,
        timeoutSeconds: ai.timeout_seconds || null,
      });
      setTestResult(t("aiSettings.connectionOk"));
    } catch (err) {
      setTestError(t("aiSettings.requestFailed", { message: String(err).slice(0, 120) }));
    }
  };

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    dialogRef.current?.querySelector<HTMLElement>("button, select, input")?.focus();
    return () => previous?.focus();
  }, []);

  const containFocus = (event: React.KeyboardEvent) => {
    if (event.key === "Escape" && !busy) {
      event.preventDefault();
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

  return (
    <div className="export-dialog-backdrop" onClick={() => !busy && onClose()}>
      <div
        ref={dialogRef}
        className="export-dialog-content settings-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-dialog-title"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={containFocus}
      >
        <h3 id="settings-dialog-title">{t("settings.title")}</h3>
        <div className="settings-tabs" role="tablist" aria-label={t("settings.title")}>
          <button role="tab" aria-selected={tab === "general"} aria-controls="settings-general-panel" className={tab === "general" ? "active" : ""} onClick={() => setTab("general")}>
            {t("settings.tabGeneral")}
          </button>
          <button role="tab" aria-selected={tab === "audio"} aria-controls="settings-audio-panel" className={tab === "audio" ? "active" : ""} onClick={() => setTab("audio")}>
            {t("settings.tabAudio")}
          </button>
          <button role="tab" aria-selected={tab === "ai"} aria-controls="settings-ai-panel" className={tab === "ai" ? "active" : ""} onClick={() => setTab("ai")}>
            {t("settings.tabAi")}
          </button>
        </div>

        {tab === "general" && (
          <div className="settings-section" id="settings-general-panel" role="tabpanel">
            <div className="export-field">
              <label htmlFor="settings-language">{t("settings.language")}</label>
              <select
                id="settings-language"
                value={settings.general.language}
                onChange={(e) => onChangeLanguage(e.target.value as Language)}
              >
                <option value="en">{t("settings.languageEn")}</option>
                <option value="ja">{t("settings.languageJa")}</option>
                <option value="ko">{t("settings.languageKo")}</option>
                <option value="de">{t("settings.languageDe")}</option>
              </select>
            </div>
            <div className="export-field">
              <label htmlFor="settings-terminology">{t("settings.terminology")}</label>
              <select id="settings-terminology" value={settings.general.terminology_mode} onChange={(event) => onChangeTerminology(event.target.value as "friendly" | "technical")}>
                <option value="friendly">{t("settings.terminologyFriendly")}</option>
                <option value="technical">{t("settings.terminologyTechnical")}</option>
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
                onChange={(e) =>
                  onChangeAudio({ ...audio, output_device: e.target.value === "" ? null : e.target.value })
                }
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
                <option value="">{t("settings.systemDefault")}</option>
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
                {inputDevices.map((device) => (
                  <option key={device.id} value={device.id}>
                    {device.name}
                  </option>
                ))}
              </select>
            </div>
            <div className="export-field">
              <label htmlFor="settings-metronome-volume">{t("settings.metronomeVolume")}</label>
              <input
                id="settings-metronome-volume"
                type="range"
                min="0"
                max="1"
                step="0.01"
                value={audio.metronome_volume}
                onChange={(e) => onChangeAudio({ ...audio, metronome_volume: Number(e.target.value) })}
              />
            </div>
            <div className="export-actions">
              <button className="btn-confirm" disabled={busy} onClick={onApplyAudio}>
                {t("settings.applyAudio")}
              </button>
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
                  const val = e.target.value === "" ? null : (e.target.value as any);
                  onChangeAi({
                    ...ai,
                    provider: val,
                    endpoint: val === "gemini" ? "" : (val === "ollama" ? "http://127.0.0.1:11434" : (val === "lm_studio" ? "http://127.0.0.1:1234" : "")),
                    model: "",
                  });
                }}
              >
                <option value="">{t("aiSettings.disabled")}</option>
                <option value="ollama">Ollama</option>
                <option value="lm_studio">LM Studio</option>
                <option value="gemini">Gemini</option>
              </select>
            </div>

            {ai.provider && (
              <>
                <div className="export-field">
                  <label htmlFor="settings-ai-endpoint">{t("aiSettings.endpoint")}</label>
                  <input
                    id="settings-ai-endpoint"
                    type="text"
                    value={ai.endpoint ?? ""}
                    onChange={(e) => onChangeAi({ ...ai, endpoint: e.target.value })}
                    placeholder={ai.provider === "ollama" ? "http://127.0.0.1:11434" : (ai.provider === "lm_studio" ? "http://127.0.0.1:1234" : "https://generativelanguage.googleapis.com")}
                  />
                </div>

                <div className="export-field">
                  <label htmlFor="settings-ai-secret">
                    {ai.provider === "gemini" ? t("aiSettings.apiKey") : t("aiSettings.bearerToken")}
                  </label>
                  <input
                    id="settings-ai-secret"
                    type="password"
                    value={secret}
                    onChange={(e) => setSecret(e.target.value)}
                    placeholder={hasSecret ? t("aiSettings.secretRegistered") : t("aiSettings.secretPlaceholder")}
                  />
                  <div style={{ marginTop: "6px", display: "flex", gap: "8px", alignItems: "center" }}>
                    <label style={{ display: "flex", alignItems: "center", gap: "4px", fontSize: "11px", fontWeight: "normal" }}>
                      <input
                        type="checkbox"
                        checked={sessionOnly}
                        onChange={(e) => setSessionOnly(e.target.checked)}
                      />
                      {t("aiSettings.sessionOnly")}
                    </label>
                    <button type="button" className="secondary" style={{ padding: "2px 8px", fontSize: "11px" }} onClick={handleSaveSecret}>
                      {t("aiSettings.registerSecret")}
                    </button>
                    {hasSecret && (
                      <button type="button" className="secondary danger" style={{ padding: "2px 8px", fontSize: "11px", color: "#f87171" }} onClick={handleDeleteSecret}>
                        {t("aiSettings.deleteSecret")}
                      </button>
                    )}
                  </div>
                </div>

                <div className="export-field">
                  <label htmlFor="settings-ai-model">{t("aiSettings.model")}</label>
                  <div style={{ display: "flex", gap: "8px" }}>
                    <input
                      id="settings-ai-model"
                      type="text"
                      style={{ flex: 1 }}
                      value={ai.model ?? ""}
                      onChange={(e) => onChangeAi({ ...ai, model: e.target.value })}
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
                      onChange={(e) => onChangeAi({ ...ai, model: e.target.value })}
                    >
                      {models.map(m => (
                        <option key={m} value={m}>{m}</option>
                      ))}
                    </select>
                  )}
                </div>

                <div className="export-field">
                  <label htmlFor="settings-ai-timeout">{t("aiSettings.timeout")}</label>
                  <input
                    id="settings-ai-timeout"
                    type="number"
                    value={ai.timeout_seconds ?? 30}
                    onChange={(e) => onChangeAi({ ...ai, timeout_seconds: Number(e.target.value) })}
                    min="1"
                    max="300"
                  />
                </div>

                {ai.provider === "gemini" && (
                  <div className="export-field">
                    <label style={{ display: "flex", alignItems: "start", gap: "6px", fontWeight: "normal" }}>
                      <input
                        type="checkbox"
                        checked={ai.cloud_consent}
                        onChange={(e) => onChangeAi({ ...ai, cloud_consent: e.target.checked })}
                      />
                      <span>
                        <strong>{t("aiSettings.cloudConsentTitle")}</strong> {t("aiSettings.cloudConsentBody")}
                      </span>
                    </label>
                  </div>
                )}

                <div style={{ marginTop: "12px", display: "flex", gap: "8px" }}>
                  <button type="button" className="secondary" onClick={handleTestConnection}>
                    {t("aiSettings.testConnection")}
                  </button>
                </div>
              </>
            )}
          </div>
        )}

        {notice && <p className="settings-notice">{notice}</p>}
        {testResult && <p className="settings-notice" style={{ color: "#4ade80" }}>{testResult}</p>}
        {testError && <p className="export-error" role="alert">{testError}</p>}
        {error && <p className="export-error" role="alert">{error}</p>}

        <div className="export-actions">
          <button className="btn-cancel" disabled={busy} onClick={onClose}>
            {t("settings.close")}
          </button>
        </div>
      </div>
    </div>
  );
}
