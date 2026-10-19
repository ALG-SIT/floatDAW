import type { ReactNode } from "react";
import { useI18n } from "../i18n";
import type { TrackDetail } from "../types";
import Fader from "./Fader";
import Knob, { formatPan } from "./Knob";
import PeakMeter from "./PeakMeter";

export interface TrackChannelControlsProps {
  track: TrackDetail;
  variant: "compact" | "inspector";
  gain: number;
  pan: number;
  mute: boolean;
  solo: boolean;
  meter?: boolean;
  busy: boolean;
  onPreviewGain: (value: number) => void;
  onCommitGain: (value: number) => void;
  onCancelGain: () => void;
  onPreviewPan: (value: number) => void;
  onCommitPan: (value: number) => void;
  onCancelPan: () => void;
  onToggleMute: () => void;
  onToggleSolo: () => void;
  masterExtras?: ReactNode;
}

/** Shared single-track level and state controls for the Mixer and Inspector. */
export function TrackChannelControls({
  track,
  variant,
  gain,
  pan,
  mute,
  solo,
  meter = true,
  busy,
  onPreviewGain,
  onCommitGain,
  onCancelGain,
  onPreviewPan,
  onCommitPan,
  onCancelPan,
  onToggleMute,
  onToggleSolo,
  masterExtras,
}: TrackChannelControlsProps) {
  const { t } = useI18n();
  const compact = variant === "compact";

  return (
    <div className={`track-channel-controls track-channel-controls-${variant}${busy ? " busy" : ""}`}>
      <Knob
        value={pan}
        min={-1}
        max={1}
        defaultValue={0}
        centerSnap
        label={t("track.panLabel")}
        format={formatPan}
        onChange={onPreviewPan}
        onCommit={onCommitPan}
        onCancel={onCancelPan}
      />
      <div className="channel-fader">
        <Fader value={gain} onChange={onPreviewGain} onCommit={onCommitGain} onCancel={onCancelGain} />
        {meter && <PeakMeter trackId={track.track_id} />}
        {masterExtras}
      </div>
      <div className="channel-buttons">
        <button
          type="button"
          disabled={busy}
          aria-label={`${track.name}, ${t("contextInspector.track.muteLabel")}`}
          title={t("contextInspector.track.muteLabel")}
          aria-pressed={mute}
          className={mute ? "active" : ""}
          onClick={(event) => { event.stopPropagation(); onToggleMute(); }}
        >{compact ? "M" : t("contextInspector.track.muteLabel")}</button>
        <button
          type="button"
          disabled={busy}
          aria-label={`${track.name}, ${t("contextInspector.track.soloLabel")}`}
          title={t("contextInspector.track.soloLabel")}
          aria-pressed={solo}
          className={solo ? "active" : ""}
          onClick={(event) => { event.stopPropagation(); onToggleSolo(); }}
        >{compact ? "S" : t("contextInspector.track.soloLabel")}</button>
      </div>
    </div>
  );
}
