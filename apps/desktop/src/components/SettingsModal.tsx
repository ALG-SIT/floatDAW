import { useState } from "react";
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
  onChangeAudio: (audio: AppSettings["audio"]) => void;
  onApplyAudio: () => void;
  onClose: () => void;
  initialTab?: "general" | "audio";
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
  onChangeAudio,
  onApplyAudio,
  onClose,
  initialTab,
}: SettingsModalProps) {
  const { t } = useI18n();
  const [tab, setTab] = useState<"general" | "audio">(initialTab ?? "general");
  const audio = settings.audio;

  return (
    <div className="export-dialog-backdrop" onClick={() => !busy && onClose()}>
      <div
        className="export-dialog-content settings-dialog"
        role="dialog"
        aria-label={t("settings.title")}
        onClick={(e) => e.stopPropagation()}
      >
        <h3>{t("settings.title")}</h3>
        <div className="settings-tabs">
          <button className={tab === "general" ? "active" : ""} onClick={() => setTab("general")}>
            {t("settings.tabGeneral")}
          </button>
          <button className={tab === "audio" ? "active" : ""} onClick={() => setTab("audio")}>
            {t("settings.tabAudio")}
          </button>
        </div>

        {tab === "general" && (
          <div className="settings-section">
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
          </div>
        )}

        {tab === "audio" && (
          <div className="settings-section">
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
                    {device.is_default_output ? " ★" : ""}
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

        {notice && <p className="settings-notice">{notice}</p>}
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
