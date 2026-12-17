import React, { useId, useMemo } from "react";
import { useI18n } from "../i18n";
import { usePointerReorder } from "../usePointerReorder";
import type { EffectInstance, PluginCatalogEntry, TrackDetail } from "../types";
import {
  PluginCatalogBrowser,
  type BuiltinPluginBrowserEntry,
} from "./PluginCatalogBrowser";
import { InstrumentCatalogPicker } from "./InstrumentCatalogPicker";
import { Icon } from "./Icon";

export interface ChannelStripInsertsProps {
  track: TrackDetail;
  input?: React.ReactNode;
  onReplace?: (effect: EffectInstance, plugin: PluginCatalogEntry) => void;
  busy: boolean;
  getEffectDisplayName: (effect: EffectInstance) => string;
  openingPluginEditorId?: string | null;
  catalog: PluginCatalogEntry[];
  builtinEffects: BuiltinPluginBrowserEntry[];
  builtinInstruments: BuiltinPluginBrowserEntry[];
  effectBrowserOpen: boolean;
  onSetEffectBrowserOpen: (open: boolean) => void;
  onInsertPlugin: (trackId: string, plugin: PluginCatalogEntry) => void;
  onOpenEditor: (trackId: string, effectId: string) => void;
  onToggleBypass: (track: TrackDetail, effect: EffectInstance) => void;
  onAddEffect: (trackId: string) => void;
  onRemoveEffect: (track: TrackDetail, effect: EffectInstance) => void;
  onReorderEffects: (
    track: TrackDetail,
    effects: EffectInstance[],
    moved: EffectInstance,
  ) => void;
  isInstrument: (effect: EffectInstance) => boolean;
  /** Identifies effects whose catalog role is known; defaults to true for legacy callers. */
  isRoleKnown?: (effect: EffectInstance) => boolean;
  cardRef?: (effectId: string, node: HTMLElement | null) => void;
  renderExtras?: (effect: EffectInstance) => React.ReactNode;
}

export function ChannelStripInserts({
  track,
  input,
  onReplace,
  busy,
  getEffectDisplayName,
  openingPluginEditorId,
  catalog,
  builtinEffects,
  builtinInstruments,
  effectBrowserOpen,
  onSetEffectBrowserOpen,
  onInsertPlugin,
  onOpenEditor,
  onToggleBypass,
  onAddEffect,
  onRemoveEffect,
  onReorderEffects,
  isInstrument,
  isRoleKnown = () => true,
  cardRef,
  renderExtras,
}: ChannelStripInsertsProps): React.JSX.Element {
  const { t } = useI18n();
  const [replaceId, setReplaceId] = React.useState<string | null>(null);
  const chainInstanceId = useId();
  const instrumentEffects = track.effects.filter(
    (effect) => isRoleKnown(effect) && isInstrument(effect),
  );
  const audioEffects = track.effects.filter(
    (effect) => isRoleKnown(effect) && !isInstrument(effect),
  );
  const unknownEffects = track.effects.filter((effect) => !isRoleKnown(effect));
  const instrumentPointerReorder = usePointerReorder({
    items: instrumentEffects,
    scopeKey: `${track.track_id}:${chainInstanceId}:instrument`,
    disabled: busy,
    getId: (effect) => effect.id,
    onReorder: (effects, moved) =>
      mergeGroupOrder("instrument", effects, moved),
  });
  const effectPointerReorder = usePointerReorder({
    items: audioEffects,
    scopeKey: `${track.track_id}:${chainInstanceId}:effects`,
    disabled: busy,
    getId: (effect) => effect.id,
    onReorder: (effects, moved) => mergeGroupOrder("effects", effects, moved),
  });

  // M01: the mixer re-renders every strip on each pendingMix/meter update, so
  // avoid a linear plugin_health scan per insert on every render.
  const healthByInstance = useMemo(
    () => new Map(track.plugin_health.map((h) => [h.instance_id, h])),
    [track.plugin_health],
  );
  const hasInstrument = instrumentEffects.length > 0;

  function mergeGroupOrder(
    group: "instrument" | "effects",
    reordered: EffectInstance[],
    moved: EffectInstance,
  ) {
    if (busy) return;
    const belongsToGroup = (effect: EffectInstance) =>
      isRoleKnown(effect) &&
      (group === "instrument" ? isInstrument(effect) : !isInstrument(effect));
    const current = track.effects.filter(belongsToGroup);
    if (
      reordered.length !== current.length ||
      !current.includes(moved) ||
      reordered.some((effect) => !current.includes(effect)) ||
      new Set(reordered.map((effect) => effect.id)).size !== current.length
    )
      return;
    let nextIndex = 0;
    const fullChain = track.effects.map((effect) =>
      belongsToGroup(effect) ? reordered[nextIndex++]! : effect,
    );
    if (fullChain.every((effect, index) => effect === track.effects[index]))
      return;
    onReorderEffects(track, fullChain, moved);
  }

  function reorderWithinGroup(
    group: "instrument" | "effects",
    items: EffectInstance[],
    from: number,
    to: number,
  ) {
    if (busy || from === to || from < 0 || to < 0 || to >= items.length) return;
    const reordered = [...items];
    const [moved] = reordered.splice(from, 1);
    if (!moved) return;
    reordered.splice(to, 0, moved);
    mergeGroupOrder(group, reordered, moved);
  }

  const openEffectBrowser = () => {
    if (busy) return;
    onAddEffect(track.track_id);
    onSetEffectBrowserOpen(true);
  };

  const renderRows = (
    items: EffectInstance[],
    pointerReorder?: typeof effectPointerReorder,
  ) =>
    items.map((effect, index) => {
      const health = healthByInstance.get(effect.id);
      const isUnhealthy = health && health.status !== "available";
      const effectName = getEffectDisplayName(effect);
      const isOpening = openingPluginEditorId === effect.id;

      return (
        <div
          key={effect.id}
          className={`insert-slot plugin-insert-row${effect.enabled ? "" : " bypassed"}${isUnhealthy ? " unhealthy" : ""}${pointerReorder?.draggingIndex === index ? " dragging" : ""}${pointerReorder?.overIndex === index && pointerReorder.draggingIndex !== index ? " drop-target" : ""}`}
          ref={(node) => cardRef?.(effect.id, node)}
          draggable={false}
          data-pointer-reorder-index={pointerReorder ? index : undefined}
          title={`${effectName} (${effect.enabled ? t("device.enabled") : t("device.bypassed")})${
            health?.status && health.status !== "available"
              ? ` [${health.status}]`
              : ""
          }`}
        >
          <button
            type="button"
            className={`insert-bypass-toggle plugin-insert-power${effect.enabled ? " active" : ""}`}
            disabled={busy}
            onClick={(e) => {
              e.stopPropagation();
              onToggleBypass(track, effect);
            }}
            aria-pressed={effect.enabled}
            aria-label={
              effect.enabled
                ? t("cmd.bypassEffectNamed", { effect: effectName })
                : t("cmd.enableEffectNamed", { effect: effectName })
            }
            title={
              effect.enabled
                ? t("cmd.bypassEffectNamed", { effect: effectName })
                : t("cmd.enableEffectNamed", { effect: effectName })
            }
          >
            <Icon name="power" size={10} />
          </button>
          <button
            type="button"
            className="insert-name plugin-insert-name"
            disabled={isOpening}
            title={`${t("pluginEditor.openInWindow")}: ${effectName}`}
            {...pointerReorder?.handleProps(index)}
            aria-busy={isOpening || undefined}
            aria-keyshortcuts={
              pointerReorder ? "Alt+ArrowUp Alt+ArrowDown" : undefined
            }
            aria-description={
              pointerReorder
                ? `Alt+↑/↓ ${t("device.reorderHint").split(/[·・]/).pop()?.trim() ?? ""}`
                : undefined
            }
            onKeyDown={(event) => {
              if (!pointerReorder) return;
              if (
                !event.altKey ||
                event.ctrlKey ||
                event.metaKey ||
                event.shiftKey ||
                (event.key !== "ArrowUp" && event.key !== "ArrowDown")
              )
                return;
              event.preventDefault();
              event.stopPropagation();
              reorderWithinGroup(
                isInstrument(effect) ? "instrument" : "effects",
                isInstrument(effect) ? instrumentEffects : audioEffects,
                index,
                index + (event.key === "ArrowUp" ? -1 : 1),
              );
            }}
            onClick={(e) => {
              e.stopPropagation();
              onOpenEditor(track.track_id, effect.id);
            }}
            aria-label={
              isOpening
                ? `${t("pluginEditor.openInWindow")}: ${effectName} (${t("pluginEditor.loading")})`
                : `${t("pluginEditor.openInWindow")}: ${effectName}`
            }
          >
            {effectName}
          </button>
          <div className="insert-slot-actions plugin-insert-actions">
            {onReplace && pointerReorder && (!isInstrument(effect) || track.kind === "midi") ? <>
              <button type="button" className="insert-replace" disabled={busy}
                aria-haspopup="dialog" aria-expanded={replaceId === effect.id}
                aria-label={`${t("mixer.replace")}: ${effectName}`} title={t("mixer.replace")}
                onClick={event => {
                  event.stopPropagation();
                  onSetEffectBrowserOpen(false);
                  setReplaceId(replaceId === effect.id ? null : effect.id);
                }}>⌄</button>
              {replaceId === effect.id && <PluginCatalogBrowser
                ariaLabel={t("mixer.replace")} overlay disabled={busy}
                replacement={{ name: effectName, id: effect.plugin_id.backend === "built_in" ? `builtin:${effect.plugin_id.id}` : `${effect.plugin_id.backend}:${effect.plugin_id.id}`, remove: () => { setReplaceId(null); onRemoveEffect(track, effect); } }}
                builtinEntries={isInstrument(effect) ? builtinInstruments : builtinEffects}
                roles={isInstrument(effect) ? ["instrument"] : track.kind === "midi" ? ["effect", "midi_effect"] : ["effect"]}
                catalog={catalog} onDismiss={() => setReplaceId(null)}
                onInsert={plugin => { if (!busy) { setReplaceId(null); onReplace(effect, plugin); } }}
              />}
            </> : (
            <button
              type="button"
              className="insert-remove plugin-insert-remove"
              disabled={busy}
              aria-label={t("device.removeNamed", { name: effectName })}
              title={t("device.remove")}
              onClick={(event) => {
                event.stopPropagation();
                onRemoveEffect(track, effect);
              }}
            >
              <Icon name="delete" size={10} />
            </button>
            )}
          </div>
          {isUnhealthy && (
            <span
              className={`insert-health-badge ${health?.status}`}
              role="img"
              aria-label={
                health?.reason
                  ? `${health.status}: ${health.reason}`
                  : health?.status
              }
              title={health?.reason || health?.status}
            >
              !
            </span>
          )}
          {renderExtras && (
            <span className="insert-extra">{renderExtras(effect)}</span>
          )}
        </div>
      );
    });

  return (
    <div
      className="channel-strip-inserts"
      role="region"
      aria-label={t("device.chainLabel")}
    >
      {input}
      {(track.kind === "bus" || track.kind === "master") && <div className="strip-input-kind">
        {t(track.kind === "bus" ? "track.kindBus" : "send.stereo")}
      </div>}
      {(track.kind === "midi" || hasInstrument) && (
        <section
          className="plugin-insert-group instrument-insert-group"
          aria-label={t("device.kindInstrument")}
        >
          <div className="plugin-insert-group-header">
            <span className="inserts-title">{t("device.kindInstrument")}</span>
            {track.kind === "midi" &&
              !hasInstrument &&
              unknownEffects.length === 0 && (
                <InstrumentCatalogPicker
                  ariaLabel={t("device.instrumentBrowser")}
                  builtinEntries={builtinInstruments}
                  catalog={catalog}
                  disabled={busy}
                  trigger={<span aria-hidden="true">+I</span>}
                  onOpen={() => {
                    onAddEffect(track.track_id);
                    onSetEffectBrowserOpen(false);
                  }}
                  onInsert={(plugin) => {
                    if (!busy) onInsertPlugin(track.track_id, plugin);
                  }}
                />
              )}
          </div>
          <div
            className="inserts-list plugin-insert-list"
            ref={instrumentPointerReorder.containerRef}
            {...instrumentPointerReorder.containerProps}
          >
            {renderRows(instrumentEffects, instrumentPointerReorder)}
          </div>
        </section>
      )}
      <section
        className="plugin-insert-group effect-insert-group"
        aria-label={t("device.kindEffect")}
      >
        <div className="plugin-insert-group-header">
          <span className="inserts-title">{t("device.kindEffect")}</span>
        </div>
        <div
          className="inserts-list plugin-insert-list"
          ref={effectPointerReorder.containerRef}
          {...effectPointerReorder.containerProps}
        >
          {renderRows(audioEffects, effectPointerReorder)}
          <div className="effect-add">
            <button
              type="button"
              className={`inserts-add-btn plugin-insert-add${audioEffects.length ? "" : " insert-slot empty"}`}
              onClick={(event) => {
                event.stopPropagation();
                openEffectBrowser();
              }}
              aria-haspopup="dialog"
              disabled={busy}
              aria-expanded={effectBrowserOpen}
              aria-label={t("device.addEffect")}
              title={t("device.addEffect")}
            >
              <span>{t("mixer.emptyInsert")}</span>
            </button>
            {effectBrowserOpen && (
              <PluginCatalogBrowser
                ariaLabel={t("device.effectBrowser")}
                builtinEntries={builtinEffects}
                catalog={catalog}
                roles={
                  track.kind === "midi" ? ["effect", "midi_effect"] : ["effect"]
                }
                disabled={busy}
                onDismiss={() => onSetEffectBrowserOpen(false)}
                overlay
                onInsert={(plugin) => {
                  if (busy) return;
                  onInsertPlugin(track.track_id, plugin);
                  onSetEffectBrowserOpen(false);
                }}
              />
            )}
          </div>
        </div>
      </section>
      {unknownEffects.length > 0 && (
        <section
          className="plugin-insert-group unknown-insert-group"
          aria-label={t("plugins.roleUnconfirmed")}
        >
          <div className="plugin-insert-group-header">
            <span className="inserts-title">
              {t("plugins.roleUnconfirmed")}
            </span>
          </div>
          <div className="inserts-list plugin-insert-list">
            {renderRows(unknownEffects)}
          </div>
        </section>
      )}
    </div>
  );
}