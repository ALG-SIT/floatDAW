import { Icon } from "./Icon";
import { useEffect, useState, useRef, useId, type ReactNode } from "react";
import { useI18n } from "../i18n";
import type { Batch, TrackDetail, ClipDetail, EffectInstance, InputDeviceInfo, MeterSegment } from "../types";
import { formatMusicalTick, meterPosition, tickToBarPosition, TICKS_PER_QUARTER } from "../renderer";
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
  clip?: ClipDetail;
  trackColor?: string;
  recording?: InspectorRecording;
  channelStrip?: (name: ReactNode) => ReactNode;
  outputLabel?: string;
  sampleRate: number;
  meterSegments?: MeterSegment[];
  busy: boolean;
  onApplyBatch: (batch: Batch) => void | boolean | Promise<boolean>;
  pluginActions?: InspectorPluginActions;
  routingControls?: ReactNode;
  pluginBrowser?: ReactNode;
  instrumentControls?: ReactNode;
  mixActions?: InspectorMixActions;
}

interface InspectorRecording {
  armed: boolean;
  disabled: boolean;
  inputSource: string | null;
  inputDevices: InputDeviceInfo[];
  onArm: () => void;
  onInput: (source: string | null) => void;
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

const tabs = [
  ["channel", "inspC.channel"], ["inserts", "mixer.inserts"],
  ["sends", "track.sends"], ["io", "inspC.io"],
] as const;
type InspectorTab = typeof tabs[number][0];
const tabPreference = "float-inspector-tab";
const kindLabel = { audio: "track.kindAudio", midi: "track.kindMidi", bus: "track.kindBus", master: "track.kindMaster" } as const;

/** Formats a musical start as `bar.beat.pulse` using the project's meter map. */
function formatClipStart(tick: number, meterSegments?: MeterSegment[]): string {
  const { bar, beat } = meterPosition(tick, meterSegments);
  return `${bar}.${beat}.${formatMusicalTick(tick % TICKS_PER_QUARTER)}`;
}

/** Bar count of a musical span, rounded to two decimals so partial bars stay visible. */
function clipBars(start: number, len: number, meterSegments?: MeterSegment[]): number {
  return Math.round((tickToBarPosition(start + len, meterSegments) - tickToBarPosition(start, meterSegments)) * 100) / 100;
}

function ClipSummary({ clip, sampleRate, meterSegments }: { clip: ClipDetail; sampleRate: number; meterSegments?: MeterSegment[] }) {
  const { t } = useI18n();
  const notes = clip.content.type === "midi" ? clip.content.value.notes : null;
  const range = notes?.reduce(([low, high], note) => [Math.min(low, note.velocity), Math.max(high, note.velocity)], [Infinity, -Infinity]);
  return <section className="ci-clip-summary" data-testid="ci-clip-summary">
    <strong>{t("clip.title")}</strong>
    <dl className="ci-props">
      <dt>{t("contextInspector.clip.startLabel")}</dt>
      <dd>{clip.placement.type === "musical" ? formatClipStart(clip.placement.start, meterSegments) : formatSampleTime(clip.placement.start, sampleRate)}</dd>
      <dt>{t("contextInspector.clip.durationLabel")}</dt>
      <dd>{clip.extent.type === "musical" && clip.placement.type === "musical" ? t("inspC.clipBars", { count: clipBars(clip.placement.start, clip.extent.len, meterSegments) }) : clip.extent.type === "musical" ? t("contextInspector.clip.ticks", { ticks: clip.extent.len }) : formatSampleTime(clip.extent.len, sampleRate)}</dd>
      {notes && <><dt>{t("clip.noteCount")}</dt><dd>{notes.length}</dd></>}
      {notes && notes.length > 0 && range && <><dt>{t("inspC.velocityRange")}</dt><dd>{range[0]}–{range[1]}</dd></>}
    </dl>
  </section>;
}

function TrackPanel({
  track, clip, trackColor, recording, channelStrip,
  outputLabel,
  sampleRate,
  meterSegments,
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

  const id = useId();
  const [preferredTab, setPreferredTab] = useState(() => globalThis.localStorage?.getItem(tabPreference));
  const availableTabs = tabs.filter(([tab]) => tab !== "sends" || routingControls != null);
  const activeTab = availableTabs.find(([tab]) => tab === preferredTab)?.[0] ?? "channel";
  const selectTab = (tab: InspectorTab) => {
    setPreferredTab(tab);
    localStorage.setItem(tabPreference, tab);
  };
  const instrument = track.kind === "midi" && pluginActions
    ? track.effects.find(effect => pluginActions.isInstrument(effect))
    : undefined;
  const output = outputLabel ?? (track.kind === "master" ? t("send.stereo") : t("track.kindMaster"));
  const nameField = (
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
  );
  const metadata = [t(kindLabel[track.kind]), instrument && pluginActions?.getDisplayName(instrument)].filter(Boolean).join(" · ") + ` → ${output}`;
  return (
    <section className="ci-panel ci-track-panel" data-testid="ci-track-panel">
      {clip && <ClipSummary clip={clip} sampleRate={sampleRate} meterSegments={meterSegments} />}
      {(!channelStrip || activeTab !== "channel") && <header className="ci-track-header">
        <span className="ci-track-color" style={{ backgroundColor: trackColor }} aria-hidden="true" />
        <div className="ci-track-identity">
          {nameField}
          <small data-testid="ci-track-output" title={metadata}>{metadata}</small>
        </div>
      </header>}

      <div className="ci-tabs" role="tablist" aria-label={t("context.tabInspector")}>
        {availableTabs.map(([tab, label], index) => <button type="button" key={tab} role="tab"
          id={`${id}-${tab}`} aria-controls={`${id}-panel-${tab}`} aria-selected={activeTab === tab}
          tabIndex={activeTab === tab ? 0 : -1} onClick={() => selectTab(tab)}
          onKeyDown={event => {
            const last = availableTabs.length - 1;
            const next = event.key === "ArrowRight" ? (index + 1) % availableTabs.length
              : event.key === "ArrowLeft" ? (index + last) % availableTabs.length
              : event.key === "Home" ? 0 : event.key === "End" ? last : -1;
            if (next < 0) return;
            event.preventDefault();
            event.stopPropagation();
            const nextTab = availableTabs[next][0];
            selectTab(nextTab);
            document.getElementById(`${id}-${nextTab}`)?.focus();
          }}>{t(label)}</button>)}
      </div>
      {availableTabs.map(([tab]) => <div key={tab} className={`ci-tab-panel ci-tab-panel-${tab}`} role="tabpanel"
        id={`${id}-panel-${tab}`} aria-labelledby={`${id}-${tab}`} hidden={activeTab !== tab}
        tabIndex={tab === "io" && !recording?.armed ? 0 : undefined}>
        {activeTab === tab && (tab === "channel" ? channelStrip?.(nameField) ?? <>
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
        >
          {recording && <button type="button" className={`track-channel-button record-arm${recording.armed ? " active" : ""}`}
            disabled={busy || recording.disabled} aria-pressed={recording.armed}
            aria-label={t(recording.armed ? "track.disarmAriaLabel" : "track.armAriaLabel", { name: track.name })}
            title={t(recording.armed ? "track.disarmAriaLabel" : "track.armAriaLabel", { name: track.name })}
            onClick={recording.onArm}><Icon name="record" size={10} /></button>}
        </TrackChannelControls>
      </div>
        </> : tab === "inserts" ? (
      <section className="ci-device-section" data-testid="ci-device-chain-section">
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

        ) : tab === "sends" ? <div className="ci-routing-controls" data-testid="ci-track-routing">{routingControls}</div> : <>
          {recording && <section className="ci-io-section" data-testid="ci-io-input-section">
            <h4>{t("device.input")}</h4>
            <label className="ci-output-route"><span>{t("inspectorTidy.recordingInput")}</span>
              {recording.armed ? <select aria-label={t("track.inputAriaLabel", { name: track.name })}
                value={recording.inputSource ?? ""} disabled={busy || recording.disabled}
                onChange={event => recording.onInput(event.target.value || null)}>
                <option value="">{t("track.defaultInput")}</option>
                {recording.inputDevices.map(device => <option key={device.id} value={device.id}>{device.name}</option>)}
                {recording.inputSource && !recording.inputDevices.some(device => device.id === recording.inputSource) &&
                  <option value={recording.inputSource}>{recording.inputSource}</option>}
              </select> : <span>{t("inspC.inputWhenArmed")}</span>}
            </label>
          </section>}
          {track.kind === "midi" && <section className="ci-io-section" data-testid="ci-io-midi-section">
            <h4>MIDI</h4>
            <label className="ci-output-route ci-bend-range"><span>{t("inspectorTidy.pitchBendWidth")}</span>
              <span className="ci-bend-value"><select aria-label={t("inspectorTidy.pitchBendWidth")} disabled={busy} value={track.pitch_bend_range ?? 2} onChange={event => {
                const value = Number(event.target.value);
                void onApplyBatch({ label: t("inspectorTidy.pitchBendWidth"), commands: [{ kind: "set_track_param", payload: { track: track.track_id, value: { type: "pitch_bend_range", value } } }] });
              }}>{Array.from({ length: 24 }, (_, index) => <option key={index + 1} value={index + 1}>±{index + 1}</option>)}</select> {t("piano.semitones")}</span>
            </label>
          </section>}
          <section className="ci-io-section" data-testid="ci-io-output-section">
            <h4>{t("device.output")}</h4>
            <div className="ci-output-route"><span>{t("inspectorTidy.outputDestination")}</span><strong title={output}>{output}</strong></div>
          </section>
        </>)}
      </div>)}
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
  trackColor?: string;
  recording?: InspectorRecording;
  channelStrip?: (name: ReactNode) => ReactNode;
  outputLabel?: string;
  sampleRate: number;
  /** Project meter map, so clip positions read in bars and beats. */
  meterSegments?: MeterSegment[];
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
  selection, trackColor, recording, channelStrip,
  outputLabel,
  sampleRate,
  meterSegments,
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
        clip={selection.kind === "clip" ? selection.clip : undefined}
        trackColor={trackColor}
        recording={recording}
        channelStrip={channelStrip}
        outputLabel={outputLabel}
        sampleRate={sampleRate}
        meterSegments={meterSegments}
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