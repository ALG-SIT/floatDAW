import { Icon } from "./Icon";
import { useEffect, useState, useRef, type ReactNode } from "react";
import { useI18n } from "../i18n";
import type { Batch, TrackDetail, ClipDetail, EffectInstance } from "../types";
import DeviceChain from "./DeviceChain";
import { TrackChannelControls } from "./TrackChannelControls";
import "../browser-inspector-ux.css";
import "../context-inspector.css";

// ---- helper ----------------------------------------------------------------

/** Convert a sample offset to a coarse mm:ss.s string for display */
function formatSampleTime(samples: number, sampleRate: number): string {
  if (sampleRate <= 0) return `${samples} smp`;
  const totalSec = samples / sampleRate;
  const min = Math.floor(totalSec / 60);
  const sec = (totalSec % 60).toFixed(1).padStart(4, "0");
  return `${min}:${sec}`;
}

// ---- sub-panels ------------------------------------------------------------

function NoSelectionPanel() {
  const { t } = useI18n();
  return (
    <section
      className="ci-panel ci-no-selection"
      data-testid="ci-no-selection"
    >
      <Icon name="select" size={24} />
      <h3 className="ci-empty-heading">
        {t("contextInspector.noSelection.heading")}
      </h3>
      <p className="ci-empty-detail">
        {t("contextInspector.noSelection.detail")}
      </p>
    </section>
  );
}

interface TrackPanelProps {
  track: TrackDetail;
  outputLabel?: string;
  sampleRate: number;
  busy: boolean;
  onApplyBatch: (batch: Batch) => void | boolean | Promise<boolean>;
  pluginActions?: InspectorPluginActions;
  routingControls?: ReactNode;
  pluginBrowser?: ReactNode;
  instrumentControls?: ReactNode;
  mixActions?: InspectorMixActions;
}

export interface InspectorMixActions {
  /** Current shared preview value, if the parent owns the project-wide mix preview. */
  gain?: number;
  /** Current shared preview value, if the parent owns the project-wide mix preview. */
  pan?: number;
  preview: (track: TrackDetail, type: "volume" | "pan", value: number) => void;
  commit: (track: TrackDetail, type: "volume" | "pan", value: number) => void;
  cancel: (track: TrackDetail, type: "volume" | "pan") => void;
}

export interface InspectorPluginActions {
  openingEditorId: string | null;
  getDisplayName: (effect: EffectInstance) => string;
  isInstrument: (effect: EffectInstance) => boolean;
  isRoleKnown?: (effect: EffectInstance) => boolean;
  onOpenEditor: (effect: EffectInstance) => void;
  onToggleEnabled: (effect: EffectInstance) => void;
  onRemove: (effect: EffectInstance) => void;
  onReorder: (reordered: EffectInstance[], moved: EffectInstance) => void;
  onAddEffect: (trackId: string) => void;
}

function TrackPanel({
  track,
  outputLabel,
  sampleRate,
  busy,
  onApplyBatch,
  pluginActions,
  routingControls,
  pluginBrowser,
  instrumentControls,
  mixActions,
}: TrackPanelProps) {
  const { t } = useI18n();
  const currentTrack = useRef(track);
  currentTrack.current = track;
  const nameDraftRef = useRef(track.name);
  const pendingRenameTrackRef = useRef<string | null>(null);
  const cancelRenameOnBlurRef = useRef(false);
  const [gainDraft, setGainDraft] = useState(track.gain_db);
  const [panDraft, setPanDraft] = useState(track.pan);
  const [nameDraft, setNameDraft] = useState(track.name);
  nameDraftRef.current = nameDraft;
  useEffect(() => {
    setGainDraft(track.gain_db);
    setPanDraft(track.pan);
  }, [track.track_id, track.gain_db, track.pan]);
  useEffect(() => {
    nameDraftRef.current = track.name;
    setNameDraft(track.name);
  }, [track.track_id, track.name]);

  const commitTrackName = async () => {
    if (cancelRenameOnBlurRef.current) {
      cancelRenameOnBlurRef.current = false;
      return;
    }
    if (pendingRenameTrackRef.current === track.track_id) return;
    const name = nameDraftRef.current.trim();
    if (!name || name === track.name) {
      nameDraftRef.current = currentTrack.current.name;
      setNameDraft(currentTrack.current.name);
      return;
    }
    pendingRenameTrackRef.current = track.track_id;
    try {
      const applied = await onApplyBatch({
        label: t("cmd.renameTrackNamed", { track: track.name }),
        commands: [{ kind: "rename_track", payload: { track: track.track_id, name } }],
      });
      if (applied === false && currentTrack.current.track_id === track.track_id) {
        nameDraftRef.current = currentTrack.current.name;
        setNameDraft(currentTrack.current.name);
      }
    } catch {
      if (currentTrack.current.track_id === track.track_id) {
        nameDraftRef.current = currentTrack.current.name;
        setNameDraft(currentTrack.current.name);
      }
    } finally {
      if (pendingRenameTrackRef.current === track.track_id) pendingRenameTrackRef.current = null;
    }
  };

  const commitTrackParam = async (type: "volume" | "pan", value: number) => {
    try {
      const applied = await onApplyBatch({
        label: type === "volume"
          ? t("cmd.setTrackParamNamed", { param: t("contextInspector.track.volumeLabel"), track: track.name })
          : t("cmd.setTrackParamNamed", { param: t("contextInspector.track.panLabel"), track: track.name }),
        commands: [{ kind: "set_track_param", payload: { track: track.track_id, value: { type, value } } }],
      });
      if (applied === false && currentTrack.current.track_id === track.track_id) {
        setGainDraft(currentTrack.current.gain_db);
        setPanDraft(currentTrack.current.pan);
      }
    } catch {
      if (currentTrack.current.track_id === track.track_id) {
        setGainDraft(currentTrack.current.gain_db);
        setPanDraft(currentTrack.current.pan);
      }
    }
  };

  const handleMuteToggle = () => {
    onApplyBatch({
      label: t("contextInspector.track.toggleMuteCommand", { name: track.name }),
      commands: [
        {
          kind: "set_track_param",
          payload: {
            track: track.track_id,
            value: { type: "mute", value: !track.mute },
          },
        },
      ],
    });
  };

  const handleSoloToggle = () => {
    onApplyBatch({
      label: t("contextInspector.track.toggleSoloCommand", { name: track.name }),
      commands: [
        {
          kind: "set_track_param",
          payload: {
            track: track.track_id,
            value: { type: "solo", value: !track.solo },
          },
        },
      ],
    });
  };

  const totalClipCount = track.clips.length;
  const allClipsUseSamples = track.clips.every(
    (candidate) => candidate.extent.type === "samples",
  );
  const totalDuration = track.clips.reduce(
    (sum, candidate) => sum + candidate.extent.len,
    0,
  );

  return (
    <section
      className="ci-panel ci-track-panel"
      data-testid="ci-track-panel"
    >
      {/* Thin insert slots lead the single-channel controls, as in the Mixer. */}
      <section className="ci-device-section" data-testid="ci-device-chain-section">
        <div className="ci-section-heading">
          <h4>{t("mixer.inserts")}</h4>
        </div>
        {pluginActions ? (
          <DeviceChain
            key={track.track_id}
            effects={track.effects}
            compact
            showInstrumentSection={track.kind === "midi"}
            instrumentControls={instrumentControls}
            openingEditorId={pluginActions.openingEditorId}
            getDisplayName={pluginActions.getDisplayName}
            isInstrument={pluginActions.isInstrument}
            isRoleKnown={pluginActions.isRoleKnown}
            onOpenEditor={pluginActions.onOpenEditor}
            onToggleEnabled={pluginActions.onToggleEnabled}
            onRemove={pluginActions.onRemove}
            onReorder={pluginActions.onReorder}
            addControls={
              <button type="button" className="ci-add-effect plugin-insert-add" aria-label={t("device.addEffect")} title={t("device.addEffect")} disabled={busy} onClick={() => pluginActions.onAddEffect(track.track_id)}>
                +
              </button>
            }
            busy={busy}
          />
        ) : (
          <ul className="ci-plugin-list" aria-label={t("mixer.inserts")}>
            {track.effects.length === 0 ? <li>{t("contextInspector.track.noEffects")}</li> : track.effects.map((effect) => (
              <li key={effect.id} className={effect.enabled ? "" : "bypassed"}>
                <span>{effect.plugin_id.id}</span>
                <span>{effect.enabled ? t("device.enabled") : t("device.bypassed")}</span>
              </li>
            ))}
          </ul>
        )}
        {pluginBrowser}
      </section>

      {routingControls && <details className="ci-routing-controls" data-testid="ci-track-routing">
        <summary>{t("track.sends")}</summary>
        {routingControls}
      </details>}

      <div className="ci-output-route" data-testid="ci-track-output">
        <span>{t("device.output")}</span>
        <strong>{outputLabel ?? (track.kind === "master" ? t("send.stereo") : t("track.kindMaster"))}</strong>
      </div>

      {/* Shared mixer controls for the selected track. */}
      {track.kind === "midi" && <label>{t("piano.bendRange")} <select aria-label={t("piano.bendRange")} disabled={busy} value={track.pitch_bend_range ?? 2} onChange={event => {
        const value = Number(event.target.value);
        void onApplyBatch({ label: t("piano.bendRange"), commands: [{ kind: "set_track_param", payload: { track: track.track_id, value: { type: "pitch_bend_range", value } } }] });
      }}>{Array.from({ length: 24 }, (_, index) => <option key={index + 1} value={index + 1}>±{index + 1}</option>)}</select> {t("piano.semitones")}</label>}
      <div className="ci-channel-control-wrap" data-testid="ci-track-channel-controls">
        <TrackChannelControls
          key={track.track_id}
          track={track}
          variant="inspector"
          gain={mixActions?.gain ?? gainDraft}
          pan={mixActions?.pan ?? panDraft}
          mute={track.mute}
          solo={track.solo}
          meter
          busy={busy}
          onPreviewGain={value => {
            if (mixActions) mixActions.preview(track, "volume", value);
            else setGainDraft(value);
          }}
          onCommitGain={value => {
            if (mixActions) mixActions.commit(track, "volume", value);
            else void commitTrackParam("volume", value);
          }}
          onCancelGain={() => {
            if (mixActions) mixActions.cancel(track, "volume");
            else setGainDraft(currentTrack.current.gain_db);
          }}
          onPreviewPan={value => {
            if (mixActions) mixActions.preview(track, "pan", value);
            else setPanDraft(value);
          }}
          onCommitPan={value => {
            if (mixActions) mixActions.commit(track, "pan", value);
            else void commitTrackParam("pan", value);
          }}
          onCancelPan={() => {
            if (mixActions) mixActions.cancel(track, "pan");
            else setPanDraft(currentTrack.current.pan);
          }}
          onToggleMute={handleMuteToggle}
          onToggleSolo={handleSoloToggle}
        />
      </div>

      {/* Keep the selected track name adjacent to its mute/solo controls. */}
      <header className="ci-track-header">
        <span className="ci-track-kind" aria-label={track.kind}>
          {track.kind.toUpperCase()}
        </span>
        <input
          className="ci-track-name-input"
          aria-label={t("cmd.renameTrackNamed", { track: track.name })}
          value={nameDraft}
          disabled={busy}
          onChange={(event) => { nameDraftRef.current = event.target.value; setNameDraft(event.target.value); }}
          onBlur={() => void commitTrackName()}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              event.stopPropagation();
              void commitTrackName();
            }
            if (event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              cancelRenameOnBlurRef.current = true;
              nameDraftRef.current = currentTrack.current.name;
              setNameDraft(currentTrack.current.name);
              event.currentTarget.blur();
            }
          }}
          title={track.name}
          data-testid="ci-track-name"
        />
      </header>

      {/* Stats row */}
      <dl className="ci-props ci-props-secondary">
        <dt>{t("contextInspector.track.clipCount")}</dt>
        <dd>{totalClipCount}</dd>
        <dt>{t("contextInspector.track.totalDuration")}</dt>
        <dd>{allClipsUseSamples ? formatSampleTime(totalDuration, sampleRate) : "—"}</dd>
      </dl>

    </section>
  );
}

// ---- public component ------------------------------------------------------

export interface ContextInspectorSelection {
  kind: "none";
}
export interface TrackSelection {
  kind: "track";
  track: TrackDetail;
}
export interface ClipSelection {
  kind: "clip";
  track: TrackDetail;
  clip: ClipDetail;
}
export type InspectorSelection =
  | ContextInspectorSelection
  | TrackSelection
  | ClipSelection;

export interface ContextInspectorProps {
  selection: InspectorSelection;
  outputLabel?: string;
  sampleRate: number;
  busy: boolean;
  onApplyBatch: (batch: Batch) => void | boolean | Promise<boolean>;
  /** Navigate to the partner (AI) context tab */
  onOpenPartner: () => void;
  /** Navigate to the device-chain bottom tab */
  onShowDeviceChain: () => void;
  /** Existing command-backed plugin actions from the app shell. */
  pluginActions?: InspectorPluginActions;
  /** Existing route controls projected by the app shell. */
  routingControls?: ReactNode;
  /** Inline effect catalog picker targeted to the selected track. */
  pluginBrowser?: ReactNode;
  instrumentControls?: ReactNode;
  /** Existing track mix previews/commits for consistent realtime feedback. */
  mixActions?: InspectorMixActions;
}

/**
 * Right-panel inspector that renders three states:
 *  - `"none"` – nothing selected
 *  - `"track"` – a track is selected
 *  - `"clip"` – a clip (and its parent track) is selected
 *
 * Uses ONLY existing applyBatch / facade command paths.
 */
export function ContextInspector({
  selection,
  outputLabel,
  sampleRate,
  busy,
  onApplyBatch,
  pluginActions,
  routingControls,
  pluginBrowser,
  instrumentControls,
  mixActions,
}: ContextInspectorProps) {
  if (selection.kind === "track" || selection.kind === "clip") {
    return (
      <TrackPanel
        track={selection.track}
        outputLabel={outputLabel}
        sampleRate={sampleRate}
        busy={busy}
        onApplyBatch={onApplyBatch}
        pluginActions={pluginActions}
        routingControls={routingControls}
        pluginBrowser={pluginBrowser}
        instrumentControls={instrumentControls}
        mixActions={mixActions}
      />
    );
  }

  return <NoSelectionPanel />;
}
