import React from "react";
import { useI18n } from "../i18n";
import type { EffectInstance, TrackDetail } from "../types";

export interface ChannelStripInsertsProps {
  track: TrackDetail;
  getEffectDisplayName: (effect: EffectInstance) => string;
  openingPluginEditorId?: string | null;
  onOpenEditor: (trackId: string, effectId: string) => void;
  onToggleBypass: (track: TrackDetail, effect: EffectInstance) => void;
  onAddEffect: (trackId: string) => void;
}

export function ChannelStripInserts({
  track,
  getEffectDisplayName,
  openingPluginEditorId,
  onOpenEditor,
  onToggleBypass,
  onAddEffect,
}: ChannelStripInsertsProps): React.JSX.Element {
  const { t } = useI18n();

  return (
    <div className="channel-strip-inserts" role="region" aria-label={t("device.effectBrowser")}>
      <div className="inserts-header">
        <span className="inserts-title">{t("mixer.inserts")}</span>
        <button
          type="button"
          className="inserts-add-btn"
          onClick={(e) => {
            e.stopPropagation();
            onAddEffect(track.track_id);
          }}
          aria-label={t("device.addEffect")}
          title={t("device.addEffect")}
        >
          +
        </button>
      </div>
      <div className="inserts-list">
        {track.effects.length === 0 ? (
          <button
            type="button"
            className="insert-slot empty"
            onClick={(e) => {
              e.stopPropagation();
              onAddEffect(track.track_id);
            }}
            title={t("device.addEffect")}
          >
            <span>{t("mixer.emptyInsert")}</span>
          </button>
        ) : (
          track.effects.map((effect) => {
            const health = track.plugin_health.find((h) => h.instance_id === effect.id);
            const isUnhealthy = health && health.status !== "available";
            const effectName = getEffectDisplayName(effect);
            const isOpening = openingPluginEditorId === effect.id;

            return (
              <div
                key={effect.id}
                className={`insert-slot${effect.enabled ? "" : " bypassed"}${isUnhealthy ? " unhealthy" : ""}`}
                title={`${effectName} (${effect.enabled ? t("device.enabled") : t("device.bypassed")})${
                  health?.status && health.status !== "available" ? ` [${health.status}]` : ""
                }`}
              >
                <button
                  type="button"
                  className={`insert-bypass-toggle${effect.enabled ? " active" : ""}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onToggleBypass(track, effect);
                  }}
                  aria-label={effect.enabled ? t("device.bypassed") : t("device.enabled")}
                  title={effect.enabled ? t("device.bypassed") : t("device.enabled")}
                >
                  {effect.enabled ? "●" : "○"}
                </button>
                <button type="button" className="insert-name" disabled={isOpening}
                  onClick={(e) => { e.stopPropagation(); onOpenEditor(track.track_id, effect.id); }}
                  aria-label={`${t("pluginEditor.openInWindow")}: ${effectName}`}>
                  {isOpening ? "..." : effectName}
                </button>
                {isUnhealthy && (
                  <span
                    className={`insert-health-badge ${health?.status}`}
                    title={health?.reason || health?.status}
                  >
                    !
                  </span>
                )}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
