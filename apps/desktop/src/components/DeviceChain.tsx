import { useId, useState, type ReactNode } from "react";
import type { EffectInstance } from "../types";
import { useI18n } from "../i18n";
import { usePointerReorder } from "../usePointerReorder";
import { Icon } from "./Icon";

export interface DeviceChainProps {
  effects: EffectInstance[];
  busy?: boolean;
  /** Renders each insert as a compact single row for narrow inspectors. */
  compact?: boolean;
  openingEditorId: string | null;
  getDisplayName: (effect: EffectInstance) => string;
  isInstrument: (effect: EffectInstance) => boolean;
  /** Whether the catalog has verified the plugin's role. Unknown roles stay out of instrument/effect ordering. */
  isRoleKnown?: (effect: EffectInstance) => boolean;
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
  /** A compact catalog anchored beside its trigger. Null opens the add picker. */
  renderInsertPicker?: (effect: EffectInstance | null, dismiss: () => void) => ReactNode;
  instrumentControls?: ReactNode;
  showInstrumentSection?: boolean;
}

const BACKEND_LABEL = { built_in: "", clap: "CLAP", vst3: "VST3", au: "AU" } as const;

/** Compact horizontal device chain: cards in signal-flow order, no inline parameter UI. */
export default function DeviceChain(props: DeviceChainProps) {
  const { t, th, isAdvanced } = useI18n();
  const { effects } = props;
  const busy = props.busy ?? false;
  const compact = props.compact ?? false;
  const chainId = useId();
  const [picker, setPicker] = useState<{ instance: string | null } | null>(null);
  const dismissPicker = () => setPicker(null);
  const togglePicker = (instance: string | null) => setPicker(current => current?.instance === instance ? null : { instance });
  const isRoleKnown = props.isRoleKnown ?? (() => true);
  const compactInstruments = compact ? effects.filter((effect) => isRoleKnown(effect) && props.isInstrument(effect)) : [];
  const compactUnknowns = compact ? effects.filter((effect) => !isRoleKnown(effect)) : [];
  const reorderableEffects = compact ? effects.filter((effect) => isRoleKnown(effect) && !props.isInstrument(effect)) : effects;
  const canOfferInstrument = compactInstruments.length === 0 && compactUnknowns.length === 0;
  const isGroupMember = (effect: EffectInstance, instrumentGroup: boolean) => isRoleKnown(effect) && props.isInstrument(effect) === instrumentGroup;
  const mergeGroupOrder = (ordered: EffectInstance[], instrumentGroup: boolean) => {
    let next = 0;
    return effects.map((effect) => isGroupMember(effect, instrumentGroup) ? ordered[next++]! : effect);
  };
  const pointerReorder = usePointerReorder({
    items: reorderableEffects,
    scopeKey: chainId,
    disabled: busy,
    getId: (effect) => effect.id,
    onReorder: (ordered, moved) => {
      if (!compact) {
        props.onReorder(ordered, moved);
        return;
      }
      props.onReorder(mergeGroupOrder(ordered, false), moved);
    },
  });
  const instrumentPointerReorder = usePointerReorder({
    items: compactInstruments,
    scopeKey: `${chainId}:instruments`,
    disabled: busy,
    getId: (effect) => effect.id,
    onReorder: (ordered, moved) => {
      if (compact) props.onReorder(mergeGroupOrder(ordered, true), moved);
    },
  });
  const reorderHint = t("device.reorderHint").split(/[·・]/).pop()?.trim() ?? "";
  const reorderDescription = `Alt+↑/↓ ${reorderHint}`;

  const reorder = (from: number, to: number, instrumentGroup = false) => {
    const group = compact && instrumentGroup ? compactInstruments : reorderableEffects;
    if (busy || from === to || from < 0 || to < 0 || to >= group.length) return;
    const next = [...group];
    const [item] = next.splice(from, 1);
    next.splice(to, 0, item);
    if (!item) return;
    if (!compact) props.onReorder(next, item);
    else props.onReorder(mergeGroupOrder(next, instrumentGroup), item);
  };

  const renderCard = (effect: EffectInstance, index: number, instrument: boolean, reorderIndex: number | null, instrumentGroup = false) => {
    const name = props.getDisplayName(effect);
    const backend = BACKEND_LABEL[effect.plugin_id.backend] || t("device.backendBuiltin");
    const opening = props.openingEditorId === effect.id;
    const reorderState = compact && instrumentGroup ? instrumentPointerReorder : pointerReorder;
    const dragging = reorderIndex !== null && reorderState.draggingIndex === reorderIndex;
    const dropTarget = reorderIndex !== null && reorderState.overIndex === reorderIndex && reorderState.draggingIndex !== reorderIndex;
    const handleProps = reorderIndex === null ? {} : reorderState.handleProps(reorderIndex);
    return (
      <div className="device-chain-item" role="listitem" key={effect.id} data-pointer-reorder-index={reorderIndex ?? undefined}>
        {!compact && index > 0 && <span className="device-chain-arrow" aria-hidden="true"><Icon name="arrowRight" size={14} /></span>}
        <article
          className={`rack-device device-card${compact ? " device-card-compact plugin-insert-row" : ""}${effect.enabled ? "" : " bypassed"}${instrument ? " instrument" : ""}${dragging ? " dragging" : ""}${dropTarget ? " drop-target" : ""}`}
          ref={(node) => props.cardRef?.(effect.id, node)}
          draggable={false}
          role="group"
          tabIndex={0}
          aria-label={name}
          aria-keyshortcuts={reorderIndex === null ? undefined : "Alt+ArrowUp Alt+ArrowDown"}
          aria-description={reorderIndex === null ? undefined : reorderDescription}
          aria-disabled={busy}
          onKeyDown={(event) => {
            if (busy || reorderIndex === null || !event.currentTarget.contains(event.target as Node) || !event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
            if (event.key === "ArrowUp" || event.key === "ArrowDown") {
              event.preventDefault();
              event.stopPropagation();
              const group = compact && instrument ? compactInstruments : reorderableEffects;
              const position = group.indexOf(effect);
              reorder(position, position + (event.key === "ArrowUp" ? -1 : 1), compact && instrument);
            }
          }}
          onDoubleClick={(event) => {
            if ((event.target as HTMLElement).closest("button")) return;
            if (!busy) props.onOpenEditor(effect);
          }}
        >
          {compact ? (
            <>
              <button type="button" disabled={busy} className={`device-power plugin-insert-power${effect.enabled ? " on" : ""}`} aria-pressed={effect.enabled}
                aria-label={t("device.toggleNamed", { name })} title={effect.enabled ? t("device.enabled") : t("device.bypassed")}
                onClick={() => props.onToggleEnabled(effect)}>
                <Icon name="power" size={10} />
              </button>
              <button type="button" className="btn-open-plugin-editor device-card-body device-card-compact-editor plugin-insert-name" disabled={busy || opening}
                {...handleProps} aria-keyshortcuts={reorderIndex === null ? undefined : "Alt+ArrowUp Alt+ArrowDown"}
                aria-description={reorderIndex === null ? undefined : reorderDescription}
                aria-label={t("device.openEditorNamed", { name })} title={t("pluginEditor.openInWindow")}
                onClick={() => props.onOpenEditor(effect)}>
                {opening ? "..." : name}
              </button>
              <div className="device-card-actions secondary plugin-insert-actions">
                {props.renderInsertPicker && reorderIndex !== null && <span className="ci-insert-replace-anchor">
                  <button type="button" className="ci-insert-replace" disabled={busy} aria-haspopup="dialog"
                    aria-expanded={picker?.instance === effect.id} aria-label={`${t("mixer.replace")}: ${name}`}
                    title={t("mixer.replace")} onClick={() => togglePicker(effect.id)}><Icon name="chevronDown" size={10} /></button>
                  {picker?.instance === effect.id && props.renderInsertPicker(effect, dismissPicker)}
                </span>}
                <button type="button" className="device-remove plugin-insert-remove" disabled={busy} aria-label={t("device.removeNamed", { name })}
                  title={t("device.remove")} onClick={() => props.onRemove(effect)}><Icon name="delete" size={10} /></button>
              </div>
            </>
          ) : <>
            <div className="device-card-top">
              <button type="button" disabled={busy} className={`device-power${effect.enabled ? " on" : ""}`} aria-pressed={effect.enabled}
                aria-label={t("device.toggleNamed", { name })} title={effect.enabled ? t("device.enabled") : t("device.bypassed")}
                onClick={() => props.onToggleEnabled(effect)}><Icon name="power" size={14} /></button>
              <div className="device-card-badges">
                <span className="device-badge kind">{instrument ? t("device.kindInstrument") : t("device.kindEffect")}</span>
                <span className="device-badge backend">{backend}</span>
              </div>
            </div>
            <strong className="device-card-name" title={name}>{name}</strong>
            <div className="device-card-status">{props.renderHealth?.(effect)}{props.renderExtras?.(effect)}</div>
            <button type="button" className="btn-open-plugin-editor device-card-body" disabled={busy || opening} {...handleProps}
              aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown" aria-description={reorderDescription}
              aria-label={t("device.openEditorNamed", { name })} title={t("pluginEditor.openInWindow")} onClick={() => props.onOpenEditor(effect)}>
              <span className="device-card-glyph" aria-hidden="true"><Icon name={instrument ? "instrument" : "mix"} size={30} /></span>
              <span className="device-card-open">{opening ? "..." : t("device.openEditor")}</span>
              {reorderIndex !== null && <span className="device-card-hint">{reorderDescription}</span>}
            </button>
            <div className="device-card-actions secondary">
              <button type="button" className="device-remove" disabled={busy} aria-label={t("device.removeNamed", { name })}
                title={t("device.remove")} onClick={() => props.onRemove(effect)}><Icon name="delete" size={12} /></button>
            </div>
          </>}
        </article>
      </div>
    );
  };

  return (
    <div className="device-chain-wrap">
      <div className="real-device-chain" role="list" aria-label={t("device.chainLabel")}>
        {!compact && effects.length === 0 && !isAdvanced && <div className="device-chain-empty">{th("device.emptyHint")}</div>}
        {compact ? <>
          {(compactInstruments.length > 0 || props.showInstrumentSection) && <div className="device-chain-section device-chain-instruments plugin-insert-group" role="group" aria-label={t("device.kindInstrument")}>
            <div className="plugin-insert-group-header"><span>{t("device.kindInstrument")}</span>{canOfferInstrument ? props.instrumentControls : undefined}</div>
            <div className="plugin-insert-list" ref={instrumentPointerReorder.containerRef} {...instrumentPointerReorder.containerProps}>
              {compactInstruments.map((effect, index) => renderCard(effect, index, true, index, true))}
            </div>
          </div>}
          {compactUnknowns.length > 0 && <div className="device-chain-section device-chain-unknown plugin-insert-group" role="group" aria-label={t("plugins.roleUnconfirmed")}>
            <div className="plugin-insert-group-header"><span>{t("plugins.roleUnconfirmed")}</span></div>
            <div className="plugin-insert-list">
              {compactUnknowns.map((effect, index) => renderCard(effect, index, false, null))}
            </div>
          </div>}
          <div className="device-chain-section device-chain-effects plugin-insert-group" role="group" aria-label={t("device.kindEffect")}>
            <div className="ci-insert-frame">
              <div className="plugin-insert-group-header"><span>{t("device.kindEffect")}</span>{props.renderInsertPicker ? <span className="ci-insert-add-anchor">
                <button type="button" className="ci-add-effect plugin-insert-add" disabled={busy} aria-haspopup="dialog"
                  aria-expanded={picker?.instance === null} aria-label={t("device.addEffect")} title={t("device.addEffect")}
                  onClick={() => togglePicker(null)}><Icon name="plus" size={12} /></button>
                {picker?.instance === null && props.renderInsertPicker(null, dismissPicker)}
              </span> : props.addControls}</div>
              <div className="plugin-insert-list" ref={pointerReorder.containerRef} {...pointerReorder.containerProps}>
                {reorderableEffects.length === 0 && compactUnknowns.length === 0 && !isAdvanced && <div className="device-chain-empty">{th("device.emptyHint")}</div>}
                {reorderableEffects.map((effect, index) => renderCard(effect, index + compactInstruments.length, false, index))}
              </div>
            </div>
          </div>
        </> : <div className="device-chain-effects" ref={pointerReorder.containerRef} {...pointerReorder.containerProps}>
          {effects.map((effect, index) => renderCard(effect, index, props.isInstrument(effect), index))}
          {props.addControls}
        </div>}
      </div>
    </div>
  );
}
