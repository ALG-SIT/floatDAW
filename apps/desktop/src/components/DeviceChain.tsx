import { useState, type ReactNode } from "react";
import type { EffectInstance } from "../types";
import { useI18n } from "../i18n";
import { Icon } from "./Icon";

export interface DeviceChainProps {
  effects: EffectInstance[];
  busy?: boolean;
  openingEditorId: string | null;
  getDisplayName: (effect: EffectInstance) => string;
  isInstrument: (effect: EffectInstance) => boolean;
  renderHealth?: (effect: EffectInstance) => ReactNode;
  renderExtras?: (effect: EffectInstance) => ReactNode;
  onOpenEditor: (effect: EffectInstance) => void;
  onToggleEnabled: (effect: EffectInstance) => void;
  onRemove: (effect: EffectInstance) => void;
  /** Receives the full new order; the caller issues the Command. */
  onReorder: (reordered: EffectInstance[], moved: EffectInstance) => void;
  cardRef?: (effectId: string, node: HTMLElement | null) => void;
  /** Add-instrument / add-effect affordances rendered after the last card. */
  addControls?: ReactNode;
}

const BACKEND_LABEL = { built_in: "", clap: "CLAP", vst3: "VST3", au: "AU" } as const;

/** Compact horizontal device chain: cards in signal-flow order, no inline parameter UI. */
export default function DeviceChain(props: DeviceChainProps) {
  const { t } = useI18n();
  const { effects } = props;
  const busy = props.busy ?? false;
  const [dragId, setDragId] = useState<string | null>(null);
  const [overId, setOverId] = useState<string | null>(null);

  const reorder = (from: number, to: number) => {
    if (busy || from === to || from < 0 || to < 0 || to >= effects.length) return;
    const next = [...effects];
    const [item] = next.splice(from, 1);
    next.splice(to, 0, item);
    props.onReorder(next, item);
  };

  return (
    <div className="device-chain-wrap">
    <div className="real-device-chain" role="list" aria-label={t("device.chainLabel")}>
      {effects.length === 0 && <div className="device-chain-empty">{t("device.emptyHint")}</div>}
      {effects.map((effect, index) => {
        const name = props.getDisplayName(effect);
        const instrument = props.isInstrument(effect);
        const backend = BACKEND_LABEL[effect.plugin_id.backend] || t("device.backendBuiltin");
        const opening = props.openingEditorId === effect.id;
        return (
          <div className="device-chain-item" role="listitem" key={effect.id}>
            {index > 0 && <span className="device-chain-arrow" aria-hidden="true"><Icon name="arrowRight" size={14} /></span>}
            <article
              className={`rack-device device-card${effect.enabled ? "" : " bypassed"}${instrument ? " instrument" : ""}${dragId === effect.id ? " dragging" : ""}${overId === effect.id && dragId !== effect.id ? " drop-target" : ""}`}
              ref={(node) => props.cardRef?.(effect.id, node)}
              draggable={!busy}
              onDragStart={(event) => {
                if (busy) { event.preventDefault(); return; }
                setDragId(effect.id);
                event.dataTransfer?.setData("text/plain", effect.id);
                if (event.dataTransfer) event.dataTransfer.effectAllowed = "move";
              }}
              onDragOver={(event) => {
                if (busy || !dragId) return;
                event.preventDefault();
                if (busy) return;
                setOverId(effect.id);
              }}
              onDrop={(event) => {
                event.preventDefault();
                const from = effects.findIndex((candidate) => candidate.id === dragId);
                setDragId(null);
                setOverId(null);
                reorder(from, index);
              }}
              onDragEnd={() => { setDragId(null); setOverId(null); }}
              onDoubleClick={(event) => {
                if ((event.target as HTMLElement).closest("button")) return;
                if (!busy) props.onOpenEditor(effect);
              }}
            >
              <div className="device-card-top">
                <button
                  type="button"
                  disabled={busy}
                  className={`device-power${effect.enabled ? " on" : ""}`}
                  aria-pressed={effect.enabled}
                  aria-label={t("device.toggleNamed", { name })}
                  title={effect.enabled ? t("device.enabled") : t("device.bypassed")}
                  onClick={() => props.onToggleEnabled(effect)}
                >
                  <Icon name="power" size={14} />
                </button>
              <div className="device-card-badges">
                <span className="device-badge kind">{instrument ? t("device.kindInstrument") : t("device.kindEffect")}</span>
                <span className="device-badge backend">{backend}</span>
              </div>
              </div>
              <strong className="device-card-name" title={name}>{name}</strong>
              <div className="device-card-status">
                {props.renderHealth?.(effect)}
                {props.renderExtras?.(effect)}
              </div>
              <button
                type="button"
                className="btn-open-plugin-editor device-card-body"
                disabled={busy || opening}
                aria-label={t("device.openEditorNamed", { name })}
                title={t("pluginEditor.openInWindow")}
                onClick={() => props.onOpenEditor(effect)}
              >
                <span className="device-card-glyph" aria-hidden="true"><Icon name={instrument ? "instrument" : "mix"} size={30} /></span>
                <span className="device-card-open">{opening ? "..." : t("device.openEditor")}</span>
                <span className="device-card-hint">{t("device.reorderHint")}</span>
              </button>
              <div className="device-card-actions secondary">
                <button type="button" className="device-move-left" disabled={busy || index === 0} aria-label={t("device.moveLeft")} title={t("device.moveLeft")} onClick={() => reorder(index, index - 1)}>
                  <Icon name="arrowRight" size={12} />
                </button>
                <button type="button" className="device-move-right" disabled={busy || index === effects.length - 1} aria-label={t("device.moveRight")} title={t("device.moveRight")} onClick={() => reorder(index, index + 1)}>
                  <Icon name="arrowRight" size={12} />
                </button>
                <button type="button" className="device-remove" disabled={busy} aria-label={t("device.removeNamed", { name })} title={t("device.remove")} onClick={() => props.onRemove(effect)}>
                  <Icon name="delete" size={12} />
                </button>
              </div>
            </article>
          </div>
        );
      })}
      {props.addControls}
    </div>
    </div>
  );
}
