import { useI18n } from "../i18n";
import type { InputDeviceInfo, RecordingStatus, TrackDetail } from "../types";

/** Changing an input also arms that track. There is only one capture owner. */
export function StripAudioInput({ track, recording, devices, disabled, onChange }: {
  track: TrackDetail;
  recording: RecordingStatus;
  devices: InputDeviceInfo[];
  disabled: boolean;
  onChange: (source: string | null, channels: 1 | 2) => void;
}) {
  const { t } = useI18n();
  const inputs = devices.filter(item => !item.id.startsWith("midir:"));
  const stereo = recording.capture_channels === 2;
  const source = recording.armed_track === track.track_id ? recording.input_source : null;
  const title = `${t("track.inputAriaLabel", { name: track.name })} · ${t(stereo ? "send.stereo" : "send.mono")}`;
  return <div className="strip-input" onClick={event => event.stopPropagation()}>
    <button type="button" className="input-format" disabled={disabled} title={title} aria-label={title}
      aria-pressed={stereo} onClick={() => onChange(source, stereo ? 1 : 2)}>
      <svg aria-hidden="true" width="18" height="14" viewBox="0 0 18 14" stroke="currentColor" strokeWidth="1.35" fill="none">
        <circle cx={stereo ? 6 : 9} cy="7" r="4.6" />
        {stereo && <circle cx="12" cy="7" r="4.6" />}
      </svg>
    </button>
    <select value={source ?? ""} disabled={disabled} aria-label={t("track.inputAriaLabel", { name: track.name })}
      title={inputs.find(item => item.id === source)?.name ?? (source ? t("send.unavailable") : t("track.defaultInput"))}
      onChange={event => onChange(event.target.value || null, stereo ? 2 : 1)}>
      <option value="">{t("settings.defaultDevice")}</option>
      {source && !inputs.some(item => item.id === source) && <option value={source}>{t("send.unavailable")}</option>}
      {inputs.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
    </select>
  </div>;
}
