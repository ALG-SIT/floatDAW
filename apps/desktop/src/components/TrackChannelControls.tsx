import { useI18n } from "../i18n";
import type { ReactNode } from "react";
import { dbToUnit, FADER_MIN_DB, formatDb, unitToDb } from "./dbMapping";
import type { TrackDetail } from "../types";
import Fader from "./Fader";
import Knob from "./Knob";
import { PAN_ENTRY, formatPan } from "../panUnits";
import PeakMeter from "./PeakMeter";

export interface TrackChannelControlsProps {
  track: TrackDetail;
  variant: "compact" | "inspector" | "header";
  children?: ReactNode;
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
}

/** Level meter drawn on the same dB law as the header fader, so the bars line up with the thumb. */
const meterOnFader = (amplitude: number) => dbToUnit(20 * Math.log10(Math.max(amplitude, 1e-9)));

/** Shared single-track controls for the arrangement headers, Mixer and Inspector. */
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
  children,
}: TrackChannelControlsProps) {
  const { t } = useI18n();
  const compact = variant !== "inspector";
  const header = variant === "header";

  return (
    <div className={`track-channel-controls track-channel-controls-${variant}${header ? " track-header-controls" : ""}${busy ? " busy" : ""}`}>
      {header && <Knob variant="fader" hideValue size="small" label={`${track.name}, ${t("track.gain")}`} value={gain} min={FADER_MIN_DB} max={6} step={0.5} defaultValue={0}
        taper={{ toUnit: dbToUnit, fromUnit: unitToDb }}
        overlay={meter && <PeakMeter trackId={track.track_id} orientation="horizontal" decorative scale={meterOnFader} />}
        format={value => `${formatDb(value)} dB`} onChange={onPreviewGain} onCommit={onCommitGain} onCancel={onCancelGain} />}
      <Knob
        size={header ? "small" : undefined}
        hideValue={header}
        value={pan}
        min={-1}
        max={1}
        defaultValue={0}
        centerSnap
        label={header ? `${track.name}, ${t("track.panLabel")}` : t("track.panLabel")}
        format={formatPan}
        entry={PAN_ENTRY}
        step={0.01}
        onChange={onPreviewPan}
        onCommit={onCommitPan}
        onCancel={onCancelPan}
      />
      {!header && <div className="channel-fader">
        <Fader value={gain} onChange={onPreviewGain} onCommit={onCommitGain} onCancel={onCancelGain} readoutPosition="above" />
        {meter && <PeakMeter trackId={track.track_id} />}
      </div>}
      <div className="channel-buttons">
        <button
          type="button"
          disabled={busy}
          aria-label={`${track.name}, ${t("contextInspector.track.muteLabel")}`}
          title={t("contextInspector.track.muteLabel")}
          aria-pressed={mute}
          className={`track-channel-button${mute ? " active" : ""}`}
          onClick={(event) => { event.stopPropagation(); onToggleMute(); }}
        >{compact ? "M" : t("contextInspector.track.muteLabel")}</button>
        <button
          type="button"
          disabled={busy}
          aria-label={`${track.name}, ${t("contextInspector.track.soloLabel")}`}
          title={t("contextInspector.track.soloLabel")}
          aria-pressed={solo}
          className={`track-channel-button${solo ? " active" : ""}`}
          onClick={(event) => { event.stopPropagation(); onToggleSolo(); }}
        >{compact ? "S" : t("contextInspector.track.soloLabel")}</button>
      </div>
      {children}
    </div>
  );
}
