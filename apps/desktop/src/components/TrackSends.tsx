import React, { useCallback, useMemo } from "react";
import { Icon } from "./Icon";
import Knob from "./Knob";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import type {
  PluginBusInfo,
  PluginBusLayout,
  PluginBusPort,
  SendRoute,
  TrackDetail,
} from "../types";
import "./track-sends-ux.css";

export interface TrackSendsProps {
  track: TrackDetail;
  tracks: TrackDetail[];
  sends: SendRoute[];
  sendsDraft: Record<string, number>;
  layouts: PluginBusLayout[];
  layoutsLoading?: boolean;
  layoutsError?: string | null;
  onRefreshLayouts?: () => void;
  variant?: "mixer" | "device";
  onPreviewGain: (source: string, destination: string, gain: number, source_output?: PluginBusPort | null, destination_input?: PluginBusPort | null) => void;
  onCommitGain: (
    source: string,
    destination: string,
    gain: number,
    enabled: boolean,
    pre_fader: boolean,
    source_output?: PluginBusPort | null,
    destination_input?: PluginBusPort | null,
  ) => void;
  onCancelGain: (source: string, destination: string, source_output?: PluginBusPort | null, destination_input?: PluginBusPort | null) => void;
  onTogglePreFader: (send: SendRoute) => void;
  onToggleEnabled: (send: SendRoute) => void;
  onRemoveSend: (send: SendRoute) => void;
  onAddSend: (
    source: string,
    destination: string,
    destination_input?: PluginBusPort | null,
    source_output?: PluginBusPort | null,
  ) => void;
  onUpdateSendRoute?: (
    send: SendRoute,
    newSourceOutput?: PluginBusPort | null,
    newDestinationInput?: PluginBusPort | null,
  ) => void;
}

export function sendRouteKey(source: string, destination: string, sourceOutput?: PluginBusPort | null, destinationInput?: PluginBusPort | null): string {
  const portKey = (port: PluginBusPort | null | undefined) => port ? `${port.instance}:${port.bus}` : "main";
  return `${source}:${destination}:${portKey(sourceOutput)}:${portKey(destinationInput)}`;
}

export function formatBusChannels(
  channels: number,
  t: (key: MessageKey, params?: Record<string, string | number>) => string,
): string {
  if (channels === 1) return t("send.mono");
  if (channels === 2) return t("send.stereo");
  return t("send.channels", { count: channels });
}

export function isPortAvailable(
  port: PluginBusPort | null | undefined,
  direction: "input" | "output",
  layouts: PluginBusLayout[],
): boolean {
  if (!port) return true; // null/undefined represents ordinary track/bus port, always valid
  const layout = layouts.find((l) => l.instance_id === port.instance);
  if (!layout) return false;
  const buses: PluginBusInfo[] = direction === "input" ? layout.inputs : layout.outputs;
  const bus = buses.find((b) => b.index === port.bus);
  return Boolean(bus && bus.active && (bus.channels === 1 || bus.channels === 2));
}

export function TrackSends({
  track,
  tracks,
  sends,
  sendsDraft,
  layouts,
  layoutsLoading = false,
  layoutsError = null,
  onRefreshLayouts,
  variant = "mixer",
  onPreviewGain,
  onCommitGain,
  onCancelGain,
  onTogglePreFader,
  onToggleEnabled,
  onRemoveSend,
  onAddSend,
  onUpdateSendRoute,
}: TrackSendsProps) {
  const { t } = useI18n();

  // Filter sends belonging to this source track
  const trackSends = useMemo(
    () => sends.filter((s) => s.source === track.track_id),
    [sends, track.track_id],
  );

  // Available plugin outputs for this source track
  const sourceOutputs = useMemo(() => {
    return layouts
      .filter((l) => l.track_id === track.track_id)
      .flatMap((l) =>
        l.outputs.map((bus) => ({
          instance: l.instance_id,
          plugin_name: l.plugin_name,
          bus,
        })),
      );
  }, [layouts, track.track_id]);

  // Destination bus tracks (excluding this track itself)
  const availableBuses = useMemo(
    () => tracks.filter((tr) => tr.kind === "bus" && tr.track_id !== track.track_id),
    [tracks, track.track_id],
  );

  // Available plugin inputs on other tracks (including sidechains on Audio/MIDI/Bus tracks)
  const availablePluginInputs = useMemo(() => {
    return layouts
      .filter((l) => l.track_id !== track.track_id)
      .flatMap((l) => {
        const destTrack = tracks.find((tr) => tr.track_id === l.track_id);
        const trackName = destTrack?.name ?? l.track_id;
        return l.inputs.map((bus) => ({
          track_id: l.track_id,
          track_name: trackName,
          instance: l.instance_id,
          plugin_name: l.plugin_name,
          bus,
        }));
      });
  }, [layouts, tracks, track.track_id]);

  // Handle Add Send selection
  const handleAddSendChange = useCallback(
    (e: React.ChangeEvent<HTMLSelectElement>) => {
      e.stopPropagation();
      const val = e.target.value;
      if (!val) return;

      if (val.startsWith("plugin:")) {
        // Encoded as plugin:destTrackId:instanceId:busIndex
        const [, destTrackId, instanceId, busIndexStr] = val.split(":");
        const busIndex = Number.parseInt(busIndexStr, 10);
        if (destTrackId && instanceId && Number.isFinite(busIndex)) {
          onAddSend(
            track.track_id,
            destTrackId,
            { instance: instanceId, bus: busIndex },
            null,
          );
        }
      } else {
        // Plain bus track
        onAddSend(track.track_id, val, null, null);
      }
      e.target.value = "";
    },
    [track.track_id, onAddSend],
  );

  const isMixer = variant === "mixer";
  const containerClass = isMixer ? "mixer-sends" : "device-sends-panel";
  const listClass = isMixer ? "sends-list" : "device-sends-list";
  const itemClass = isMixer ? "mixer-send-item" : "device-send-item";

  return (
    <div className={containerClass}>
      <div className="sends-header">
        {isMixer ? (
          <span className="sends-title">{t("track.sends")}</span>
        ) : (
          <h3>{t("track.sends")}</h3>
        )}
        {layoutsLoading && (
          <span className="sends-status-pill" title={t("send.layoutsLoading")}>
            …
          </span>
        )}
        {layoutsError && (
          <button
            type="button"
            className="sends-error-pill"
            onClick={onRefreshLayouts}
            title={t("send.layoutsError")}
            aria-label={t("send.layoutsError")}
          >
            !
          </button>
        )}
      </div>

      <div className={listClass}>
        {trackSends.map((send) => {
          const destTrack = tracks.find((tr) => tr.track_id === send.destination);
          const destTrackName = destTrack?.name ?? send.destination;
          const key = sendRouteKey(send.source, send.destination, send.source_output, send.destination_input);
          const gainValue = sendsDraft[key] ?? send.gain;

          // Check source availability
          const isSourceValid = isPortAvailable(send.source_output, "output", layouts);
          // Check destination availability
          const isDestValid = send.destination_input
            ? isPortAvailable(send.destination_input, "input", layouts)
            : destTrack?.kind === "bus";
          const isRouteUnavailable = !isSourceValid || !isDestValid;

          // Build descriptive destination label
          let destLabel = destTrackName;
          if (send.destination_input) {
            const destLayout = layouts.find(
              (l) => l.instance_id === send.destination_input?.instance,
            );
            const inBus = destLayout?.inputs.find(
              (b) => b.index === send.destination_input?.bus,
            );
            if (destLayout && inBus) {
              const scTag = inBus.sidechain ? ` [${t("send.sidechain")}]` : "";
              destLabel = `${destTrackName} > ${destLayout.plugin_name}: ${inBus.name}${scTag} (${formatBusChannels(inBus.channels, t)})`;
            } else {
              destLabel = `${destTrackName} > [${t("send.unavailable")}: ${send.destination_input.instance}:${send.destination_input.bus}]`;
            }
          }

          // Build source label if non-default
          let sourceLabel = t("send.trackOutput");
          if (send.source_output) {
            const srcLayout = layouts.find(
              (l) => l.instance_id === send.source_output?.instance,
            );
            const outBus = srcLayout?.outputs.find(
              (b) => b.index === send.source_output?.bus,
            );
            if (srcLayout && outBus) {
              sourceLabel = `${srcLayout.plugin_name}: ${outBus.name} (${formatBusChannels(outBus.channels, t)})`;
            } else {
              sourceLabel = `[${t("send.unavailable")}: ${send.source_output.instance}:${send.source_output.bus}]`;
            }
          }

          // Destination inputs available on target destination track
          const destTrackInputs = layouts
            .filter((l) => l.track_id === send.destination)
            .flatMap((l) =>
              l.inputs.map((b) => ({
                instance: l.instance_id,
                plugin_name: l.plugin_name,
                bus: b,
              })),
            );

          // Current source port value string
          const currentSourceVal = send.source_output
            ? `${send.source_output.instance}:${send.source_output.bus}`
            : "";

          // Current dest port value string
          const currentDestVal = send.destination_input
            ? `${send.destination_input.instance}:${send.destination_input.bus}`
            : "";

          const hasSourceDropdown = sourceOutputs.length > 0 || Boolean(send.source_output);
          const hasDestDropdown = destTrackInputs.length > 0 || Boolean(send.destination_input);

          return (
            <div
              key={key}
              className={`${itemClass}${isRouteUnavailable ? " is-unavailable" : ""}`}
            >
              <div className="send-item-header">
                <span className="send-dest-name" title={destLabel}>
                  {destLabel}
                </span>
                {isRouteUnavailable && (
                  <span
                    className="send-unavailable-badge"
                    title={t("send.unavailableRoute")}
                  >
                    {t("send.unavailable")}
                  </span>
                )}
              </div>

              {/* Multibus port selectors when endpoints are configurable */}
              {(hasSourceDropdown || hasDestDropdown) && (
                <div className="send-multibus-selectors">
                  {/* Source Output Selector */}
                  {hasSourceDropdown && onUpdateSendRoute && (
                    <div className="send-port-field">
                      <label className="send-port-label">{t("send.sourceOutput")}:</label>
                      <select
                        className="send-port-select"
                        aria-label={t("send.sourceOutput")}
                        value={
                          !send.source_output
                            ? ""
                            : isSourceValid
                              ? currentSourceVal
                              : "unavailable_source"
                        }
                        onClick={(e) => e.stopPropagation()}
                        onChange={(e) => {
                          e.stopPropagation();
                          const val = e.target.value;
                          if (val === "unavailable_source") return;
                          if (!val) {
                            onUpdateSendRoute(send, null, undefined);
                          } else {
                            const [inst, bIdx] = val.split(":");
                            onUpdateSendRoute(
                              send,
                              { instance: inst, bus: Number.parseInt(bIdx, 10) },
                              undefined,
                            );
                          }
                        }}
                      >
                        <option value="">{t("send.trackOutput")}</option>
                        {sourceOutputs.map((out) => (
                          <option
                            key={`${out.instance}:${out.bus.index}`}
                            value={`${out.instance}:${out.bus.index}`}
                            disabled={!out.bus.active || ![1, 2].includes(out.bus.channels)}
                          >
                            {out.plugin_name}: {out.bus.name} (
                            {formatBusChannels(out.bus.channels, t)})
                          </option>
                        ))}
                        {!isSourceValid && send.source_output && (
                          <option value="unavailable_source" disabled>
                            {sourceLabel}
                          </option>
                        )}
                      </select>
                    </div>
                  )}

                  {/* Destination Input Selector */}
                  {hasDestDropdown && onUpdateSendRoute && (
                    <div className="send-port-field">
                      <label className="send-port-label">{t("send.destinationInput")}:</label>
                      <select
                        className="send-port-select"
                        aria-label={t("send.destinationInput")}
                        value={
                          !send.destination_input
                            ? ""
                            : isDestValid
                              ? currentDestVal
                              : "unavailable_dest"
                        }
                        onClick={(e) => e.stopPropagation()}
                        onChange={(e) => {
                          e.stopPropagation();
                          const val = e.target.value;
                          if (val === "unavailable_dest") return;
                          if (!val) {
                            onUpdateSendRoute(send, undefined, null);
                          } else {
                            const [inst, bIdx] = val.split(":");
                            onUpdateSendRoute(
                              send,
                              undefined,
                              { instance: inst, bus: Number.parseInt(bIdx, 10) },
                            );
                          }
                        }}
                      >
                        {destTrack?.kind === "bus" && (
                          <option value="">{t("send.busMixInput")}</option>
                        )}
                        {destTrackInputs.map((inp) => (
                          <option
                            key={`${inp.instance}:${inp.bus.index}`}
                            value={`${inp.instance}:${inp.bus.index}`}
                            disabled={!inp.bus.active || ![1, 2].includes(inp.bus.channels)}
                          >
                            {inp.plugin_name}: {inp.bus.name}
                            {inp.bus.sidechain ? ` [${t("send.sidechain")}]` : ""} (
                            {formatBusChannels(inp.bus.channels, t)})
                          </option>
                        ))}
                        {!isDestValid && send.destination_input && (
                          <option value="unavailable_dest" disabled>
                            [{t("send.unavailable")}]
                          </option>
                        )}
                      </select>
                    </div>
                  )}
                </div>
              )}

              <div className="send-controls">
                <Knob
                  value={gainValue}
                  min={-60}
                  max={6}
                  defaultValue={0}
                  label={t("track.gain")}
                  onChange={(gain: number) => onPreviewGain(track.track_id, send.destination, gain, send.source_output, send.destination_input)}
                  onCommit={(value: number) =>
                    onCommitGain(
                      track.track_id,
                      send.destination,
                      value,
                      send.enabled,
                      send.pre_fader,
                      send.source_output,
                      send.destination_input,
                    )
                  }
                  onCancel={() => onCancelGain(track.track_id, send.destination, send.source_output, send.destination_input)}
                />
                <button
                  type="button"
                  className={`send-pre-toggle ${send.pre_fader ? "active" : ""}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onTogglePreFader(send);
                  }}
                  title={t("track.prePost")}
                >
                  {send.pre_fader ? t("send.preShort") : t("send.postShort")}
                </button>
                <button
                  type="button"
                  className={`send-enable-toggle ${send.enabled ? "active" : ""}`}
                  aria-label={t("send.enableToggle")}
                  aria-pressed={send.enabled}
                  onClick={(e) => {
                    e.stopPropagation();
                    onToggleEnabled(send);
                  }}
                >
                  {send.enabled ? t("send.stateOn") : t("send.stateOff")}
                </button>
                <button
                  type="button"
                  className="send-remove-btn"
                  aria-label={t("track.removeSend")}
                  onClick={(e) => {
                    e.stopPropagation();
                    onRemoveSend(send);
                  }}
                  title={t("track.removeSend")}
                >
                  <Icon name="close" />
                </button>
              </div>
            </div>
          );
        })}
      </div>

      <div className="add-send-wrapper">
        <select
          className="add-send-select"
          onClick={(e) => e.stopPropagation()}
          onChange={handleAddSendChange}
          defaultValue=""
          aria-label={t("track.addSend")}
        >
          <option value="">{t("track.addSend")}</option>
          {availableBuses.length > 0 && (
            <optgroup label={t("send.buses")}>
              {availableBuses.map((bus) => (
                <option key={bus.track_id} value={bus.track_id}>
                  {bus.name}
                </option>
              ))}
            </optgroup>
          )}
          {availablePluginInputs.length > 0 && (
            <optgroup label={t("send.pluginInputs")}>
              {availablePluginInputs.map((item) => (
                <option
                  key={`plugin:${item.track_id}:${item.instance}:${item.bus.index}`}
                  value={`plugin:${item.track_id}:${item.instance}:${item.bus.index}`}
                            disabled={!item.bus.active || ![1, 2].includes(item.bus.channels)}
                >
                  {item.track_name} &gt; {item.plugin_name}: {item.bus.name}
                  {item.bus.sidechain ? ` [${t("send.sidechain")}]` : ""} (
                  {formatBusChannels(item.bus.channels, t)})
                </option>
              ))}
            </optgroup>
          )}
        </select>
      </div>
    </div>
  );
}
