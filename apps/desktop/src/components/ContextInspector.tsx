import Knob, { formatPan } from "./Knob";
import { Icon } from "./Icon";
import { useEffect, useState, useRef } from "react";
import { formatTickDuration, formatTickPosition } from "../renderer";
import { useI18n, formatMessage } from "../i18n";
import type { MessageKey } from "../locales/en";
import type { Batch, Command, TrackDetail, ClipDetail } from "../types";
import "../browser-inspector-ux.css";

// ---- helper ----------------------------------------------------------------

/** Convert a sample offset to a coarse mm:ss.s string for display */
function formatSampleTime(samples: number, sampleRate: number): string {
  if (sampleRate <= 0) return `${samples} smp`;
  const totalSec = samples / sampleRate;
  const min = Math.floor(totalSec / 60);
  const sec = (totalSec % 60).toFixed(1).padStart(4, "0");
  return `${min}:${sec}`;
}

/** Clamp gain_db to a display-friendly range */
function formatGainDb(db: number): string {
  if (!Number.isFinite(db)) return "—";
  return `${db >= 0 ? "+" : ""}${db.toFixed(1)} dB`;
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
}

function TrackPanel({
  track,
  sampleRate,
  busy,
  onApplyBatch,
  onShowDeviceChain,
  terminologyMode,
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
  const [abstractValues, setAbstractValues] = useState(() => abstractValuesForTrack(track));
  const [gainDraft, setGainDraft] = useState(track.gain_db);
  const [panDraft, setPanDraft] = useState(track.pan);
  useEffect(() => setAbstractValues(abstractValuesForTrack(track)), [track]);
  useEffect(() => {
    setGainDraft(track.gain_db);
    setPanDraft(track.pan);
  }, [track.track_id, track.gain_db, track.pan]);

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
      {/* Track identity */}
      <header className="ci-track-header">
        <span className="ci-track-kind" aria-label={track.kind}>
          {track.kind.toUpperCase()}
        </span>
        <h3 className="ci-track-name" title={track.name}>{track.name}</h3>
      </header>

      {/* Mixer snapshot — read-only; editable from bottom dock / mixer */}
      <dl className="ci-props">
        <dt>{t("contextInspector.track.volumeLabel")}</dt>
        <dd data-testid="ci-track-volume">
          <Knob size="small" label={`${track.name}, ${t("contextInspector.track.volumeLabel")}`} value={gainDraft} min={-60} max={6} step={0.5} defaultValue={0}
            disabled={busy} format={formatGainDb} onChange={setGainDraft} onCommit={value => void commitTrackParam("volume", value)}
            onCancel={() => setGainDraft(currentTrack.current.gain_db)} />
        </dd>

        <dt>{t("contextInspector.track.panLabel")}</dt>
        <dd data-testid="ci-track-pan">
          <Knob size="small" label={`${track.name}, ${t("contextInspector.track.panLabel")}`} value={panDraft} min={-1} max={1} step={0.01} defaultValue={0} centerSnap
            disabled={busy} format={formatPan} onChange={setPanDraft} onCommit={value => void commitTrackParam("pan", value)}
            onCancel={() => setPanDraft(currentTrack.current.pan)} />
        </dd>
      </dl>

      {/* Quick action buttons */}
      <div className="ci-actions">
        <button
          className={`ci-toggle-btn${track.mute ? " active" : ""}`}
          disabled={busy}
          onClick={handleMuteToggle}
          aria-pressed={track.mute}
          data-testid="ci-track-mute"
        >
          {t("contextInspector.track.muteLabel")}
        </button>
        <button
          className={`ci-toggle-btn${track.solo ? " active" : ""}`}
          disabled={busy}
          onClick={handleSoloToggle}
          aria-pressed={track.solo}
          data-testid="ci-track-solo"
        >
          {t("contextInspector.track.soloLabel")}
        </button>
      </div>

      {/* Stats row */}
      <dl className="ci-props ci-props-secondary">
        <dt>{t("contextInspector.track.clipCount")}</dt>
        <dd>{totalClipCount}</dd>
        <dt>{t("contextInspector.track.totalDuration")}</dt>
        <dd>{allClipsUseSamples ? formatSampleTime(totalDuration, sampleRate) : "—"}</dd>
      </dl>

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

interface ClipPanelProps {
  track: TrackDetail;
  clip: ClipDetail;
  sampleRate: number;
  busy: boolean;
  onApplyBatch: (batch: Batch) => void | boolean | Promise<boolean>;
  onShowClipDetail: () => void;
}

function ClipPanel({
  track,
  clip,
  sampleRate,
  busy,
  onApplyBatch,
  onShowClipDetail,
}: ClipPanelProps) {
  const { t } = useI18n();
  const [gainDraft, setGainDraft] = useState(clip.gain_db);
  const currentClip = useRef(clip);
  currentClip.current = clip;
  useEffect(() => setGainDraft(clip.gain_db), [clip.clip_id, clip.gain_db]);

  const commitGain = async (gain: number) => {
    try {
      const applied = await onApplyBatch({
        label: t("cmd.setClipGain"),
        commands: [{ kind: "set_clip_gain", payload: { clip: clip.clip_id, gain } }],
      });
      if (applied === false && currentClip.current.clip_id === clip.clip_id) setGainDraft(currentClip.current.gain_db);
    } catch {
      if (currentClip.current.clip_id === clip.clip_id) setGainDraft(currentClip.current.gain_db);
    }
  };

  const startSamples =
    clip.placement.type === "absolute"
      ? clip.placement.start
      : clip.placement.start; // canonical musical ticks

  const durationSamples = clip.extent.len ?? 0;

  const clipKind = clip.content.type === "audio" ? "Audio" : "MIDI";

  const handleMuteToggle = () => {
    onApplyBatch({
      label: t("contextInspector.clip.toggleMuteCommand", { name: track.name }),
      commands: [
        {
          kind: "set_clip_muted",
          payload: { clip_id: clip.clip_id, muted: !clip.muted },
        },
      ],
    });
  };

  return (
    <section
      className="ci-panel ci-clip-panel"
      data-testid="ci-clip-panel"
    >
      {/* Clip identity */}
      <header className="ci-track-header">
        <span className="ci-track-kind" aria-label={clipKind}>
          {clipKind}
        </span>
        <h3 className="ci-track-name" title={`${track.name} · ${clip.clip_id}`}>{track.name}</h3>
      </header>

      {/* Clip metrics */}
      <dl className="ci-props">
        <dt>{t("contextInspector.clip.gainLabel")}</dt>
        <dd data-testid="ci-clip-gain">
          <Knob size="small" label={t("contextInspector.clip.gainLabel")} value={gainDraft} min={-60} max={12} step={0.5} defaultValue={0}
            disabled={busy} format={formatGainDb} onChange={setGainDraft} onCommit={value => void commitGain(value)}
            onCancel={() => setGainDraft(currentClip.current.gain_db)} />
        </dd>

        <dt>{t("contextInspector.clip.startLabel")}</dt>
        <dd data-testid="ci-clip-start">
          {clip.placement.type === "absolute"
            ? formatSampleTime(startSamples, sampleRate)
            : formatTickPosition(startSamples)}
        </dd>

        <dt>{t("contextInspector.clip.durationLabel")}</dt>
        <dd data-testid="ci-clip-duration">
          {clip.extent.type === "samples"
            ? formatSampleTime(durationSamples, sampleRate)
            : formatTickDuration(durationSamples)}
        </dd>
      </dl>

      {/* Mute toggle */}
      {clip.content.type === "audio" && (
        <div className="ci-actions">
          <button
            className={`ci-toggle-btn${clip.muted ? " active" : ""}`}
            disabled={busy}
            onClick={handleMuteToggle}
            aria-pressed={!!clip.muted}
            data-testid="ci-clip-mute"
          >
            {t("contextInspector.track.muteLabel")}
          </button>
        </div>
      )}

      {/* Deep-link to the clip tab */}
      <div className="ci-row-link" role="group">
        <span className="ci-effects-count">
          {clip.clip_id.slice(0, 8)}
        </span>
        <button
          className="ci-link-btn"
          onClick={onShowClipDetail}
          disabled={busy}
        >
          {t("contextInspector.clip.showDetail")}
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
  /** Navigate to the clip inspector bottom tab */
  onShowClipDetail: () => void;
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
  onShowClipDetail,
  terminologyMode = "friendly",
}: ContextInspectorProps) {
  if (selection.kind === "clip") {
    return (
      <ClipPanel
        track={selection.track}
        clip={selection.clip}
        sampleRate={sampleRate}
        busy={busy}
        onApplyBatch={onApplyBatch}
        onShowClipDetail={onShowClipDetail}
      />
    );
  }

  if (selection.kind === "track") {
    return (
      <TrackPanel
        track={selection.track}
        sampleRate={sampleRate}
        busy={busy}
        onApplyBatch={onApplyBatch}
        onShowDeviceChain={onShowDeviceChain}
        terminologyMode={terminologyMode}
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
