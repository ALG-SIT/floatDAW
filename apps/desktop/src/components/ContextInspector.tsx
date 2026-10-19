import Knob from "./Knob";
import { Icon } from "./Icon";
import { useEffect, useState, useRef, type ReactNode } from "react";
import { useI18n, formatMessage } from "../i18n";
import type { MessageKey } from "../locales/en";
import type { Batch, Command, TrackDetail, ClipDetail, EffectInstance, ParameterMetadata } from "../types";
import DeviceChain from "./DeviceChain";
import { TrackChannelControls } from "./TrackChannelControls";
import GenericEffectParameterGrid from "./GenericEffectParameterGrid";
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

interface NoSelectionPanelProps {
  onClickOutline: () => void;
}

function NoSelectionPanel({ onClickOutline }: NoSelectionPanelProps) {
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
      {/* Nudge toward the history tab as a useful secondary action */}
      <button className="ci-link-btn" onClick={onClickOutline}>
        {t("inspector.askPartner")}
      </button>
    </section>
  );
}

interface TrackPanelProps {
  track: TrackDetail;
  sampleRate: number;
  busy: boolean;
  onApplyBatch: (batch: Batch) => void | boolean | Promise<boolean>;
  onShowDeviceChain: () => void;
  terminologyMode: "friendly" | "technical";
  pluginActions?: InspectorPluginActions;
  parameterMetadata: ParameterMetadata[];
  routingControls?: ReactNode;
  pluginBrowser?: ReactNode;
  instrumentControls?: ReactNode;
  mixActions?: InspectorMixActions;
  onPreviewEffect?: (effect: EffectInstance, paramId: string, value: number) => Promise<unknown> | void;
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
  sampleRate,
  busy,
  onApplyBatch,
  onShowDeviceChain,
  terminologyMode,
  pluginActions,
  parameterMetadata,
  routingControls,
  pluginBrowser,
  instrumentControls,
  mixActions,
  onPreviewEffect,
}: TrackPanelProps) {
  const { t } = useI18n();
  const effectsLabel =
    track.effects.length === 0
      ? t("contextInspector.track.noEffects")
      : t("contextInspector.track.effectsCount", {
          count: track.effects.length,
        });
  const currentTrack = useRef(track);
  currentTrack.current = track;
  const nameDraftRef = useRef(track.name);
  const pendingRenameTrackRef = useRef<string | null>(null);
  const cancelRenameOnBlurRef = useRef(false);
  const [abstractValues, setAbstractValues] = useState(() => abstractValuesForTrack(track));
  const [gainDraft, setGainDraft] = useState(track.gain_db);
  const [panDraft, setPanDraft] = useState(track.pan);
  const [nameDraft, setNameDraft] = useState(track.name);
  nameDraftRef.current = nameDraft;
  useEffect(() => setAbstractValues(abstractValuesForTrack(track)), [track]);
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

  const commitAbstract = async (control: AbstractControl, value: number) => {
    try {
      const applied = await onApplyBatch(buildAbstractTrackBatch(track, control, value, t));
      if (applied === false && currentTrack.current.track_id === track.track_id) setAbstractValues(abstractValuesForTrack(currentTrack.current));
    } catch {
      if (currentTrack.current.track_id === track.track_id) setAbstractValues(abstractValuesForTrack(currentTrack.current));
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
          <span>{effectsLabel}</span>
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
        <strong>{track.kind === "master" ? t("send.stereo") : t("track.kindMaster")}</strong>
      </div>

      {/* Shared mixer controls for the selected track. */}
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

      {track.effects.length > 0 && <details className="ci-plugin-parameters-section" data-testid="ci-plugin-parameters">
        <summary>{t("contextInspector.track.parameters")}</summary>
        <div className="ci-plugin-parameters">
          {track.effects.map((effect) => (
            <details className="ci-plugin-parameter-details" key={effect.id}>
              <summary>{pluginActions?.getDisplayName(effect) ?? effect.plugin_id.id}</summary>
              <GenericEffectParameterGrid
                effect={effect}
                parameterMetadata={parameterMetadata}
                onPreview={(paramId, value) => onPreviewEffect?.(effect, paramId, value)}
                onCommit={(paramId, value) => onApplyBatch({
                    label: t("cmd.setEffectParam", { effect: pluginActions?.getDisplayName(effect) ?? effect.plugin_id.id, param: paramId }),
                    commands: [{ kind: "set_effect_param", payload: { instance: effect.id, param_id: paramId, value } }],
                  })}
              />
            </details>
          ))}
        </div>
      </details>}

      <details className="ci-abstract-details">
        <summary>{t("contextInspector.soundCharacterAriaLabel")}</summary>
        <div className="ci-abstract-controls">
          {(["presence", "brightness", "width", "space"] as const).map((control) => (
          <div className="ci-abstract-knob" key={control}>
            <span>{abstractControlLabel(control, terminologyMode, t)}</span>
            <Knob label={abstractControlLabel(control, terminologyMode, t)} value={abstractValues[control]} min={0} max={1} step={0.01} defaultValue={0.5}
              disabled={busy} format={value => `${Math.round(value * 100)}%`}
              onChange={value => setAbstractValues(current => ({ ...current, [control]: value }))}
              onCommit={value => commitAbstract(control, value)} onCancel={() => setAbstractValues(abstractValuesForTrack(track))} />
          </div>
          ))}
        </div>
      </details>

      {/* Effects summary with navigation shortcut */}
      <div className="ci-row-link" role="group">
        <span className="ci-effects-count">{effectsLabel}</span>
        <button
          className="ci-link-btn"
          onClick={onShowDeviceChain}
          disabled={busy}
        >
          {t("contextInspector.track.showDetail")}
        </button>
      </div>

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
  sampleRate: number;
  busy: boolean;
  onApplyBatch: (batch: Batch) => void | boolean | Promise<boolean>;
  /** Navigate to the partner (AI) context tab */
  onOpenPartner: () => void;
  /** Navigate to the device-chain bottom tab */
  onShowDeviceChain: () => void;
  /** Existing command-backed plugin actions from the app shell. */
  pluginActions?: InspectorPluginActions;
  /** Metadata for inline, editable effect parameters. */
  parameterMetadata?: ParameterMetadata[];
  /** Existing route controls projected by the app shell. */
  routingControls?: ReactNode;
  /** Inline effect catalog picker targeted to the selected track. */
  pluginBrowser?: ReactNode;
  instrumentControls?: ReactNode;
  /** Existing track mix previews/commits for consistent realtime feedback. */
  mixActions?: InspectorMixActions;
  /** Preview a plugin parameter through the existing realtime parameter path. */
  onPreviewEffect?: (effect: EffectInstance, paramId: string, value: number) => Promise<unknown> | void;
  /** Result-oriented or DAW-technical labels over the same controls. */
  terminologyMode?: "friendly" | "technical";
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
  sampleRate,
  busy,
  onApplyBatch,
  onOpenPartner,
  onShowDeviceChain,
  pluginActions,
  parameterMetadata = [],
  routingControls,
  pluginBrowser,
  instrumentControls,
  mixActions,
  onPreviewEffect,
  terminologyMode = "friendly",
}: ContextInspectorProps) {
  if (selection.kind === "track" || selection.kind === "clip") {
    return (
      <TrackPanel
        track={selection.track}
        sampleRate={sampleRate}
        busy={busy}
        onApplyBatch={onApplyBatch}
        onShowDeviceChain={onShowDeviceChain}
        terminologyMode={terminologyMode}
        pluginActions={pluginActions}
        parameterMetadata={parameterMetadata}
        routingControls={routingControls}
        pluginBrowser={pluginBrowser}
        instrumentControls={instrumentControls}
        mixActions={mixActions}
        onPreviewEffect={onPreviewEffect}
      />
    );
  }

  return <NoSelectionPanel onClickOutline={onOpenPartner} />;
}

export type AbstractControl = "presence" | "brightness" | "width" | "space";

type TranslateFn = (key: MessageKey, vars?: Record<string, string | number>) => string;
const defaultT: TranslateFn = (key, vars) => formatMessage("en", key, vars);

export function abstractControlLabel(
  control: AbstractControl,
  terminologyMode: "friendly" | "technical",
  t: TranslateFn = defaultT,
): string {
  const friendly: Record<AbstractControl, MessageKey> = {
    presence: "contextInspector.friendlyPresence",
    brightness: "contextInspector.labelBrightness",
    width: "contextInspector.labelWidth",
    space: "contextInspector.labelSpace",
  };
  const technical: Record<AbstractControl, MessageKey> = {
    presence: "contextInspector.technicalPresence",
    brightness: "contextInspector.descBrightness",
    width: "contextInspector.descWidth",
    space: "contextInspector.technicalSpace",
  };
  return t((terminologyMode === "technical" ? technical : friendly)[control]);
}

/// Wet/dry balance Space applies for one normalized room size.
///
/// Space is the only owner of the reverb's `mix`, so this is also the seed a reverb
/// created by another abstract control starts from.
function reverbMixForSpace(space: number): number {
  return space * 0.35;
}

/// Reads the Space position a track's reverb currently represents.
function spaceValueForTrack(track: TrackDetail): number {
  const reverb = track.effects.find((effect) => effect.plugin_id.id === "float.reverb");
  return Math.max(0, Math.min(1, reverb?.params.room_size ?? DEFAULT_SPACE));
}

/// Space position shown for a track that has no reverb yet.
const DEFAULT_SPACE = 0.35;

function abstractValuesForTrack(track: TrackDetail): Record<AbstractControl, number> {
  const eq = track.effects.find((effect) => effect.plugin_id.id === "float.eq");
  const reverb = track.effects.find((effect) => effect.plugin_id.id === "float.reverb");
  const clamp = (value: number) => Math.max(0, Math.min(1, value));
  return {
    presence: clamp(((eq?.params.mid_gain_db ?? 0) + 4) / 8),
    brightness: clamp(((eq?.params.high_gain_db ?? 0) + 6) / 12),
    width: clamp(reverb?.params.width ?? 0.5),
    space: clamp(reverb?.params.room_size ?? DEFAULT_SPACE),
  };
}

/** Maps beginner-facing controls to ordinary, persisted effect commands. */
export function buildAbstractTrackBatch(
  track: TrackDetail,
  control: AbstractControl,
  rawValue: number,
  t: TranslateFn = defaultT,
): Batch {
  const value = Math.max(0, Math.min(1, rawValue));
  const commands: Command[] = [];
  const newEffects = new Map<string, string>();
  const ensureEffect = (pluginId: "float.eq" | "float.comp" | "float.reverb") => {
    const current = track.effects.find((effect) => effect.plugin_id.id === pluginId);
    if (current) return current.id;
    const pending = newEffects.get(pluginId);
    if (pending) return pending;
    const instance = crypto.randomUUID();
    newEffects.set(pluginId, instance);
    commands.push({
      kind: "insert_effect",
      payload: {
        track: track.track_id,
        instance,
        plugin_id: `builtin:${pluginId}`,
        at: track.effects.length + newEffects.size - 1,
      },
    });
    return instance;
  };
  const setParam = (instance: string, param_id: string, parameterValue: number) => commands.push({
    kind: "set_effect_param",
    payload: { instance, param_id, value: parameterValue },
  });

  if (control === "brightness") {
    setParam(ensureEffect("float.eq"), "high_gain_db", -6 + value * 12);
  } else if (control === "presence") {
    const eq = ensureEffect("float.eq");
    const compressor = ensureEffect("float.comp");
    setParam(eq, "mid_gain_db", -4 + value * 8);
    setParam(eq, "mid_frequency_hz", 2800);
    setParam(compressor, "threshold_db", -8 - value * 20);
    setParam(compressor, "ratio", 1 + value * 3);
  } else if (control === "width") {
    const existing = track.effects.find((effect) => effect.plugin_id.id === "float.reverb");
    const reverb = ensureEffect("float.reverb");
    setParam(reverb, "width", value);
    // Width owns width alone. It used to also write `mix` when it created the reverb,
    // which Space then overwrote from its own room size, so the two sliders silently
    // fought over one parameter. A reverb created here instead starts at the mix Space
    // would give for its current position, keeping one owner per parameter.
    if (!existing) {
      setParam(reverb, "mix", reverbMixForSpace(spaceValueForTrack(track)));
    }
  } else {
    const reverb = ensureEffect("float.reverb");
    setParam(reverb, "room_size", value);
    setParam(reverb, "mix", reverbMixForSpace(value));
  }

  return {
    label: t("contextInspector.setAbstractControl", { control: abstractControlLabel(control, "friendly", t), value: Math.round(value * 100) }),
    commands,
  };
}
