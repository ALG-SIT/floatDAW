import React, { useCallback, useEffect, useMemo, useRef, useState, useId } from "react";
import { createPortal } from "react-dom";
import { useModalFocus } from "../useModalFocus";
import { Icon } from "./Icon";
import Knob from "./Knob";
import { MixerSendMenu, type SendChoice } from "./MixerSendMenu";
import { MixerSendRow } from "./MixerSendRow";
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

export type SendActionResult = void | boolean | { error: string };
type SendAction = SendActionResult | Promise<SendActionResult>;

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
  onlyRoute?: string;
  onPreviewGain: (source: string, destination: string, gain: number, source_output?: PluginBusPort | null, destination_input?: PluginBusPort | null) => void;
  onCommitGain: (
    source: string,
    destination: string,
    gain: number,
    enabled: boolean,
    pre_fader: boolean,
    source_output?: PluginBusPort | null,
    destination_input?: PluginBusPort | null,
  ) => SendAction;
  onCancelGain: (source: string, destination: string, source_output?: PluginBusPort | null, destination_input?: PluginBusPort | null) => void;
  onTogglePreFader: (send: SendRoute) => SendAction;
  onToggleEnabled: (send: SendRoute) => SendAction;
  onRemoveSend: (send: SendRoute) => SendAction;
  onAddSend: (
    source: string,
    destination: string,
    destination_input?: PluginBusPort | null,
    source_output?: PluginBusPort | null,
  ) => SendAction;
  onCreateBusSend?: (source: string) => SendAction;
  disabled?: boolean;
  onUpdateSendRoute?: (
    send: SendRoute,
    newSourceOutput?: PluginBusPort | null,
    newDestinationInput?: PluginBusPort | null,
    destination?: string,
  ) => SendAction;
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

/** Mirrors the track-pair identity and DAG checks; CommandBus remains authoritative. */
export function sendCreationError(
  source: string, destination: string, tracks: TrackDetail[], sends: SendRoute[],
  destinationInput?: PluginBusPort | null, sourceOutput?: PluginBusPort | null,
  layouts: PluginBusLayout[] = [], allowExisting = false,
): MessageKey | null {
  if (source === destination) return "send.selfRoute";
  const src = tracks.find(track => track.track_id === source);
  const dst = tracks.find(track => track.track_id === destination);
  if (!src || src.kind === "master" || !dst || dst.kind === "master"
    || (!destinationInput && dst.kind !== "bus")) return "send.invalidRoute";
  const ownsPort = (trackId: string, port: PluginBusPort, direction: "input" | "output") =>
    layouts.some(layout => layout.track_id === trackId && layout.instance_id === port.instance)
    && isPortAvailable(port, direction, layouts);
  if ((sourceOutput && !ownsPort(source, sourceOutput, "output"))
    || (destinationInput && !ownsPort(destination, destinationInput, "input"))) return "send.invalidRoute";
  if (!allowExisting && sends.some(send => send.source === source && send.destination === destination)) {
    return "send.duplicateRoute";
  }
  const visited = new Set<string>();
  const pending = [destination];
  while (pending.length) {
    const current = pending.pop()!;
    if (current === source) return "send.cycleRoute";
    if (visited.has(current)) continue;
    visited.add(current);
    for (const send of sends) {
      if (send.source === current && !(send.source === source && send.destination === destination)) {
        pending.push(send.destination);
      }
    }
  }
  return null;
}

export function TrackSends(props: TrackSendsProps) {
  const {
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
    onCreateBusSend,
    disabled = false,
    onUpdateSendRoute,
  } = props;
  const { t } = useI18n();
  const [expandedPorts, setExpandedPorts] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const pendingRef = useRef(false);
  const [activeRoute, setActiveRoute] = useState<{ key: string; label: string; x: number; y: number } | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; key?: string; label: string } | null>(null);
  const dialogTitleId = useId();
  const { dialogRef, onKeyDown } = useModalFocus({ open: activeRoute !== null, onEscape: () => setActiveRoute(null) });
  const perform = async (action: () => SendAction) => {
    if (disabled || pendingRef.current) return;
    pendingRef.current = true;
    setPending(true);
    setError(null);
    try {
      const result = await action();
      if (result === false) setError(t("send.operationFailed"));
      else if (result && typeof result === "object") setError(result.error);
    } catch {
      setError(t("send.operationFailed"));
    } finally {
      pendingRef.current = false;
      setPending(false);
    }
  };
  const busy = disabled || pending;

  // Filter sends belonging to this source track
  const trackSends = useMemo(
    () => sends.filter((s) => s.source === track.track_id),
    [sends, track.track_id],
  );

  const selected = menu?.key ? trackSends.find(send =>
    sendRouteKey(send.source, send.destination, send.source_output, send.destination_input) === menu.key) : undefined;
  useEffect(() => {
    if (busy || (menu?.key && !selected)) setMenu(null);
  }, [busy, menu, selected]);
  useEffect(() => { setMenu(null); }, [track.track_id]);

  useEffect(() => {
    if (activeRoute && !trackSends.some(send => sendRouteKey(send.source, send.destination, send.source_output, send.destination_input) === activeRoute.key)) {
      setActiveRoute(null);
    }
  }, [activeRoute, trackSends]);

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
      .filter((l) => l.track_id !== track.track_id && tracks.some(tr => tr.track_id === l.track_id && tr.kind !== "master"))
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
      if (!val || busy) return;
      e.target.value = "";

      // Resolve the selected option: track and instance IDs themselves contain colons.
      const input = availablePluginInputs.find(item =>
        `plugin:${item.track_id}:${item.instance}:${item.bus.index}` === val);
      const destination = input?.track_id ?? val;
      const port = input ? { instance: input.instance, bus: input.bus.index } : null;
      const reason = sendCreationError(track.track_id, destination, tracks, sends, port, null, layouts);
      if (reason) setError(t(reason));
      else void perform(() => onAddSend(track.track_id, destination, port, null));
    },
    [track.track_id, tracks, sends, layouts, availablePluginInputs, onAddSend, busy, t],
  );

  const buses = tracks.filter(item => item.kind === "bus");
  const busLabel = (bus: TrackDetail) => `${t("track.kindBus")} ${buses.indexOf(bus) + 1}`;
  const renderMenu = () => {
    if (!menu || busy || (menu.key && !selected)) return null;
    const close = () => setMenu(null);
    const run = (action: () => SendAction) => { close(); void perform(action); };
    const choice = (destination: string, label: string, port: PluginBusPort | null): SendChoice => {
      const reason = sendCreationError(track.track_id, destination, tracks, sends, port,
        selected?.source_output, layouts, selected?.destination === destination);
      return { destination, label, port, reason: reason ? t(reason) : null };
    };
    const choices = availableBuses.map(bus => choice(bus.track_id, `${busLabel(bus)} → ${bus.name}`, null));
    if (!selected) {
      for (const item of availablePluginInputs) {
        const tag = item.bus.sidechain ? ` [${t("send.sidechain")}]` : "";
        choices.push(choice(item.track_id,
          `${item.track_name} > ${item.plugin_name}: ${item.bus.name}${tag} (${formatBusChannels(item.bus.channels, t)})`,
          { instance: item.instance, bus: item.bus.index }));
      }
    }
    return <MixerSendMenu x={menu.x} y={menu.y} label={menu.label} send={selected} choices={selected && !onUpdateSendRoute ? [] : choices}
      onClose={close} onDetails={() => {
        close();
        if (menu.key) setActiveRoute({ ...menu, key: menu.key });
      }}
      onChoose={({ destination, port }) => run(() => selected
        ? onUpdateSendRoute?.(selected, undefined, port, destination)
        : onAddSend(track.track_id, destination, port, null))}
      onCreate={onCreateBusSend ? () => run(() => onCreateBusSend(track.track_id)) : undefined}
      onTogglePre={() => selected && run(() => onTogglePreFader(selected))}
      onRemove={() => selected && run(() => onRemoveSend(selected))}
      onCopy={selected && track.gain_db >= -60 && track.gain_db <= 6
        ? () => run(() => onCommitGain(selected.source, selected.destination, track.gain_db, selected.enabled,
          selected.pre_fader, selected.source_output, selected.destination_input)) : undefined} />;
  };

  const isMixer = variant === "mixer";
  const containerClass = isMixer ? "mixer-sends" : "device-sends-panel";
  const listClass = isMixer ? "sends-list" : "device-sends-list";


  return (
    <div className={containerClass} onClick={event => event.stopPropagation()}
      onKeyDown={event => { if (!event.currentTarget.closest(".send-dialog")) event.stopPropagation(); }} aria-busy={pending}>
      {renderMenu()}
      {activeRoute && createPortal(
        <div className="send-dialog-backdrop" onClick={event => {
          event.stopPropagation();
          if (event.target === event.currentTarget) setActiveRoute(null);
        }}>
          <div className="send-dialog" role="dialog" aria-modal="true" aria-labelledby={dialogTitleId}
            ref={dialogRef} tabIndex={-1} onKeyDown={onKeyDown}
            style={{ left: `clamp(8px, ${activeRoute.x}px, 100vw - min(288px, 100vw - 16px) - 8px)`,
              ...(activeRoute.y < window.innerHeight / 2
                ? { top: Math.max(8, activeRoute.y), maxHeight: `calc(100dvh - ${Math.max(8, activeRoute.y) + 8}px)` }
                : { bottom: Math.max(8, window.innerHeight - activeRoute.y), maxHeight: Math.max(0, activeRoute.y - 8) }),
            }}>
            <header className="send-dialog-header">
              <h2 id={dialogTitleId}>{activeRoute.label}</h2>
              <button type="button" onClick={() => setActiveRoute(null)} aria-label={t("common.close")}><Icon name="close" /></button>
            </header>
            <div onClickCapture={event => {
              // Preserve modal focus when a mutation temporarily disables the pressed action.
              if (event.target instanceof Element && event.target.closest(".send-controls button")) {
                dialogRef.current?.querySelector<HTMLButtonElement>(".send-dialog-header button")?.focus();
              }
            }}>
              <TrackSends {...props} variant="device" onlyRoute={activeRoute.key} />
            </div>
          </div>
        </div>, document.body,
      )}
      {!props.onlyRoute && <div className="sends-header">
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
        <div className="add-send-wrapper">
          {!isMixer && onCreateBusSend && <button type="button" className="send-create-bus" disabled={busy}
            onClick={() => void perform(() => onCreateBusSend(track.track_id))}>{t("send.createBus")}</button>}
          {isMixer ? <button type="button" className="send-menu-add" disabled={busy} aria-haspopup="dialog"
            aria-label={t("track.addSend")} title={t("track.addSend")} onClick={event => {
              const bounds = event.currentTarget.getBoundingClientRect();
              setMenu({ label: t("track.addSend"), x: bounds.left, y: bounds.bottom });
            }}><Icon name="plus" size={14} /></button> : <label className="send-add-picker"><Icon name="plus" /><select
            disabled={busy}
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
                  <option key={bus.track_id} value={bus.track_id} disabled={trackSends.some(send => send.destination === bus.track_id)}>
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
                    disabled={trackSends.some(send => send.destination === item.track_id) || !item.bus.active || ![1, 2].includes(item.bus.channels)}
                  >
                    {item.track_name} &gt; {item.plugin_name}: {item.bus.name}
                    {item.bus.sidechain ? ` [${t("send.sidechain")}]` : ""} (
                    {formatBusChannels(item.bus.channels, t)})
                  </option>
                ))}
              </optgroup>
            )}
          </select></label>}
        </div>
      </div>}

      <div className={listClass}>
        {trackSends.map((send, index) => {
          const destTrack = tracks.find((tr) => tr.track_id === send.destination);
          const destTrackName = destTrack?.name ?? send.destination;
          const key = sendRouteKey(send.source, send.destination, send.source_output, send.destination_input);
          if (props.onlyRoute && props.onlyRoute !== key) return null;
          const gainValue = sendsDraft[key] ?? send.gain;

          // Check source availability
          const isSourceValid = !send.source_output || (layouts.some(l => l.track_id === track.track_id && l.instance_id === send.source_output?.instance) && isPortAvailable(send.source_output, "output", layouts));
          // Check destination availability
          const isDestValid = send.destination_input
            ? layouts.some(l => l.track_id === send.destination && l.instance_id === send.destination_input?.instance) && isPortAvailable(send.destination_input, "input", layouts)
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

          const busName = destTrack?.kind === "bus" ? busLabel(destTrack) : "";
          const path = busName ? `${busName} → ${destLabel}` : destLabel;
          if (isMixer) return <MixerSendRow key={key} label={busName || destLabel} value={gainValue} saved={send.gain}
            description={`${t("mixer.sendNumber", { index: index + 1 })} → ${path}`}
            onToggle={() => void perform(() => onToggleEnabled(send))}
            enabled={send.enabled} unavailable={isRouteUnavailable} disabled={busy}
            onPreview={gain => onPreviewGain(send.source, send.destination, gain, send.source_output, send.destination_input)}
            onCommit={gain => void perform(() => onCommitGain(send.source, send.destination, gain, send.enabled, send.pre_fader, send.source_output, send.destination_input))}
            onCancel={() => onCancelGain(send.source, send.destination, send.source_output, send.destination_input)}
            onActions={(x, y, openMenu) => openMenu
              ? setMenu({ key, label: path, x, y }) : setActiveRoute({ key, label: destLabel, x, y })} />;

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

          const canEditPorts = onUpdateSendRoute && (hasSourceDropdown || hasDestDropdown);
          const portsOpen = props.onlyRoute != null || expandedPorts === key;
          return (
            <div
              key={key}
              className={`device-send-item${isRouteUnavailable ? " is-unavailable" : ""}`}
            >
              <div className="send-item-header">
                {canEditPorts && !props.onlyRoute ? (
                  <button type="button" className="send-dest-name" title={destLabel}
                    aria-expanded={portsOpen} onClick={() => setExpandedPorts(portsOpen ? null : key)}>
                    {destTrackName}
                  </button>
                ) : <span className="send-dest-name" title={destLabel}>{destLabel}</span>}
                {isRouteUnavailable && (
                  <span
                    className="send-unavailable-badge"
                    title={t("send.unavailableRoute")}
                  >
                    {t("send.unavailable")}
                  </span>
                )}
              </div>

              {onUpdateSendRoute && availableBuses.length > 0 && <label className="send-change-picker">
                {!props.onlyRoute && <Icon name="chevronDown" />}
                <select className="send-bus-route" title={t("cmd.updateSendRoute")}
                  disabled={busy} aria-label={t("cmd.updateSendRoute")} value={send.destination}
                  onChange={event => {
                    const destination = event.currentTarget.value;
                    if (destination !== send.destination) void perform(() => onUpdateSendRoute(send, undefined, null, destination));
                  }}>
                  {destTrack?.kind !== "bus" && <option value={send.destination}>{destLabel}</option>}
                  {availableBuses.map(bus => <option key={bus.track_id} value={bus.track_id}
                    disabled={bus.track_id !== send.destination && !!sendCreationError(send.source, bus.track_id, tracks, sends, null, send.source_output, layouts)}>
                    {bus.name}
                  </option>)}
                </select>
              </label>}
              {/* Multibus port selectors when endpoints are configurable */}
              {canEditPorts && (
                <div className="send-multibus-selectors" hidden={!portsOpen}>
                  {/* Source Output Selector */}
                  {hasSourceDropdown && (
                    <div className="send-port-field">
                      <label className="send-port-label">{t("send.sourceOutput")}:</label>
                      <select
                        disabled={busy}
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
                            void perform(() => onUpdateSendRoute(send, null, undefined));
                          } else {
                            const out = sourceOutputs.find(out => `${out.instance}:${out.bus.index}` === val);
                            if (out && out.bus.active && [1, 2].includes(out.bus.channels)) {
                              void perform(() => onUpdateSendRoute(send, { instance: out.instance, bus: out.bus.index }, undefined));
                            }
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
                  {hasDestDropdown && (
                    <div className="send-port-field">
                      <label className="send-port-label">{t("send.destinationInput")}:</label>
                      <select
                        disabled={busy}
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
                            void perform(() => onUpdateSendRoute(send, undefined, null));
                          } else {
                            const inp = destTrackInputs.find(inp => `${inp.instance}:${inp.bus.index}` === val);
                            if (inp && inp.bus.active && [1, 2].includes(inp.bus.channels)) {
                              void perform(() => onUpdateSendRoute(send, undefined, { instance: inp.instance, bus: inp.bus.index }));
                            }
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
                {!props.onlyRoute && <Knob
                  disabled={busy}
                  format={value => `${Number(value.toFixed(2))} dB`}
                  value={gainValue}
                  min={-60}
                  max={6}
                  defaultValue={0}
                  step={0.5}
                  label={t("track.gain")}
                  onChange={(gain: number) => onPreviewGain(track.track_id, send.destination, gain, send.source_output, send.destination_input)}
                  onCommit={(value: number) =>
                    void perform(() => onCommitGain(
                      track.track_id,
                      send.destination,
                      value,
                      send.enabled,
                      send.pre_fader,
                      send.source_output,
                      send.destination_input,
                    ))
                  }
                  onCancel={() => onCancelGain(track.track_id, send.destination, send.source_output, send.destination_input)}
                />}
                <button
                  type="button"
                  disabled={busy}
                  aria-label={t("track.prePost")}
                  aria-pressed={send.pre_fader}
                  className={`send-pre-toggle ${send.pre_fader ? "active" : ""}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    void perform(() => onTogglePreFader(send));
                  }}
                  title={t(send.source_output ? "send.pluginOutputPreFader" : "track.prePost")}
                >
                  {send.pre_fader ? t("send.preShort") : t("send.postShort")}
                </button>
                <button
                  type="button"
                  disabled={busy}
                  className={`send-enable-toggle ${send.enabled ? "active" : ""}`}
                  aria-label={t("send.enableToggle")}
                  title={send.enabled ? t("send.stateOn") : t("send.stateOff")}
                  aria-pressed={send.enabled}
                  onClick={(e) => {
                    e.stopPropagation();
                    void perform(() => onToggleEnabled(send));
                  }}
                >
                  {props.onlyRoute ? (send.enabled ? t("send.stateOn") : t("send.stateOff")) : <Icon name="power" />}
                </button>
                <button
                  type="button"
                  disabled={busy}
                  className="send-remove-btn"
                  aria-label={t("track.removeSend")}
                  onClick={(e) => {
                    e.stopPropagation();
                    void perform(() => onRemoveSend(send));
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

      {error && <p className="send-action-error" role="alert">{error}</p>}
    </div>
  );
}