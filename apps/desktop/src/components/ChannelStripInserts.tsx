import React, { useMemo } from "react";
import { useI18n } from "../i18n";
import type { EffectInstance, PluginCatalogEntry, TrackDetail } from "../types";
import { PluginCatalogBrowser, type BuiltinPluginBrowserEntry } from "./PluginCatalogBrowser";
import { InstrumentCatalogPicker } from "./InstrumentCatalogPicker";
import { Icon } from "./Icon";

export interface ChannelStripInsertsProps {
  track: TrackDetail;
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
  onReorderEffects: (track: TrackDetail, effects: EffectInstance[], moved: EffectInstance) => void;
  isInstrument: (effect: EffectInstance) => boolean;
  cardRef?: (effectId: string, node: HTMLElement | null) => void;
  renderExtras?: (effect: EffectInstance) => React.ReactNode;
}

export function ChannelStripInserts({
  track,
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
  cardRef,
  renderExtras,
}: ChannelStripInsertsProps): React.JSX.Element {
  const { t } = useI18n();

  // M01: the mixer re-renders every strip on each pendingMix/meter update, so
  // avoid a linear plugin_health scan per insert on every render.
  const healthByInstance = useMemo(
    () => new Map(track.plugin_health.map((h) => [h.instance_id, h])),
    [track.plugin_health],
  );
  const hasInstrument = track.effects.some(isInstrument);

  const reorder = (from: number, to: number) => {
    if (busy || from === to || from < 0 || to < 0 || to >= track.effects.length) return;
    const effects = [...track.effects];
    const [moved] = effects.splice(from, 1);
    effects.splice(to, 0, moved);
    onReorderEffects(track, effects, moved);
  };

  const openEffectBrowser = () => {
    if (busy) return;
    onAddEffect(track.track_id);
    onSetEffectBrowserOpen(true);
  };

  return (
    <div className="channel-strip-inserts" role="region" aria-label={t("device.effectBrowser")}>
      <div className="inserts-header">
        <span className="inserts-title">{t("mixer.inserts")}</span>
        <div className="inserts-add-controls">
          {track.kind === "midi" && !hasInstrument && <InstrumentCatalogPicker
            ariaLabel={t("device.instrumentBrowser")}
            builtinEntries={builtinInstruments}
            catalog={catalog}
            disabled={busy}
            trigger={<span aria-hidden="true">+I</span>}
            onOpen={() => {
              onAddEffect(track.track_id);
              onSetEffectBrowserOpen(false);
            }}
            onInsert={(plugin) => { if (!busy) onInsertPlugin(track.track_id, plugin); }}
          />}
          <div className="effect-add">
            <button
              type="button"
              className="inserts-add-btn"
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
              +
            </button>
            {effectBrowserOpen && <PluginCatalogBrowser
              ariaLabel={t("device.effectBrowser")}
              builtinEntries={builtinEffects}
              catalog={catalog}
              roles={track.kind === "midi" ? ["effect", "midi_effect"] : ["effect"]}
              disabled={busy}
              onDismiss={() => onSetEffectBrowserOpen(false)}
              overlay
              onInsert={(plugin) => {
                if (busy) return;
                onInsertPlugin(track.track_id, plugin);
                onSetEffectBrowserOpen(false);
              }}
            />}
          </div>
        </div>
      </div>
      <div className="inserts-list">
        {track.effects.length === 0 ? (
          <button
            type="button"
            className="insert-slot empty"
            disabled={busy}
            onClick={(e) => {
              e.stopPropagation();
              openEffectBrowser();
            }}
            title={t("device.addEffect")}
          >
            <span>{t("mixer.emptyInsert")}</span>
          </button>
        ) : (
          track.effects.map((effect, index) => {
            const health = healthByInstance.get(effect.id);
            const isUnhealthy = health && health.status !== "available";
            const effectName = getEffectDisplayName(effect);
            const isOpening = openingPluginEditorId === effect.id;

            return (
              <div
                key={effect.id}
                className={`insert-slot${effect.enabled ? "" : " bypassed"}${isUnhealthy ? " unhealthy" : ""}`}
                ref={(node) => cardRef?.(effect.id, node)}
                title={`${effectName} (${effect.enabled ? t("device.enabled") : t("device.bypassed")})${
                  health?.status && health.status !== "available" ? ` [${health.status}]` : ""
                }`}
              >
                <button
                  type="button"
                  className={`insert-bypass-toggle${effect.enabled ? " active" : ""}`}
                  disabled={busy}
                  onClick={(e) => {
                    e.stopPropagation();
                    onToggleBypass(track, effect);
                  }}
                  aria-pressed={effect.enabled}
                  aria-label={effect.enabled
                    ? t("cmd.bypassEffectNamed", { effect: effectName })
                    : t("cmd.enableEffectNamed", { effect: effectName })}
                  title={effect.enabled
                    ? t("cmd.bypassEffectNamed", { effect: effectName })
                    : t("cmd.enableEffectNamed", { effect: effectName })}
                >
                  <Icon name="power" size={10} />
                </button>
                <button type="button" className="insert-name" disabled={isOpening} title={effectName}
                  aria-busy={isOpening || undefined}
                  onClick={(e) => { e.stopPropagation(); onOpenEditor(track.track_id, effect.id); }}
                  aria-label={isOpening
                    ? `${t("pluginEditor.openInWindow")}: ${effectName} (${t("pluginEditor.loading")})`
                    : `${t("pluginEditor.openInWindow")}: ${effectName}`}>
                  {effectName}
                </button>
                <div className="insert-slot-actions">
                  <button type="button" className="insert-move-earlier" disabled={busy || index === 0}
                    aria-label={t("device.moveLeft")} title={t("device.moveLeft")}
                    onClick={(event) => { event.stopPropagation(); reorder(index, index - 1); }}>
                    <Icon name="arrowRight" size={10} />
                  </button>
                  <button type="button" className="insert-move-later" disabled={busy || index === track.effects.length - 1}
                    aria-label={t("device.moveRight")} title={t("device.moveRight")}
                    onClick={(event) => { event.stopPropagation(); reorder(index, index + 1); }}>
                    <Icon name="arrowRight" size={10} />
                  </button>
                  <button type="button" className="insert-remove" disabled={busy}
                    aria-label={t("device.removeNamed", { name: effectName })} title={t("device.remove")}
                    onClick={(event) => { event.stopPropagation(); onRemoveEffect(track, effect); }}>
                    <Icon name="delete" size={10} />
                  </button>
                </div>
                {isUnhealthy && (
                  <span
                    className={`insert-health-badge ${health?.status}`}
                    role="img"
                    aria-label={health?.reason ? `${health.status}: ${health.reason}` : health?.status}
                    title={health?.reason || health?.status}
                  >
                    !
                  </span>
                )}
                {renderExtras && <span className="insert-extra">{renderExtras(effect)}</span>}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
