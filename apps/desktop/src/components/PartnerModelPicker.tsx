import { useEffect, useId, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { aiServices, canSetPartnerReasoning, listModels, sameProvider, type AiModelInfo, type PartnerAiSettings } from "../partnerProviders";
import { Icon } from "./Icon";
import "./partner-redesign.css";

type Listing = { state: "loading" | "disconnected" | "error" } | { state: "ready"; models: AiModelInfo[] };

export function PartnerModelPicker({ ai, disabled, onSave, onNew, onUsage }: {
  ai: PartnerAiSettings | undefined;
  disabled: boolean;
  onSave: (ai: PartnerAiSettings) => Promise<boolean>;
  onNew: () => void;
  onUsage: () => void;
}) {
  const { t } = useI18n();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [browse, setBrowse] = useState(false);
  const [listing, setListing] = useState<Listing>({ state: "loading" });
  const [saveFailed, setSaveFailed] = useState(false);
  const active = aiServices(ai).find(provider => sameProvider(provider.id, ai?.provider));
  const target = browse ? active : undefined;
  const open = browse;
  const provider = target?.id;
  const endpoint = ai?.endpoint ?? target?.endpoint;
  useEffect(() => {
    if (!provider || !target) return;
    let current = true;
    void listModels({ ...target, endpoint: endpoint ?? null }).then(models => {
      if (current) setListing({ state: "ready", models });
    }).catch(() => { if (current) setListing({ state: "error" }); });
    return () => { current = false; };
  }, [provider, endpoint]);

  useEffect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setBrowse(false);
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  const chooseModel = async (model: string) => {
    if (!ai || !target || disabled) return;
    const next = { ...ai, model };
    if (await onSave(next)) {
      setBrowse(false);
      trigger.current?.focus();
    } else setSaveFailed(true);
  };
  return <div className="partner-model-picker" ref={root} onBlur={event => {
    if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setBrowse(false);
  }} onKeyDown={event => {
    if (event.key === "Escape" && open) {
      event.preventDefault();
      event.stopPropagation();
      trigger.current?.focus();
      setBrowse(false);
    }
  }}>
    <button ref={trigger} type="button" className="partner-model-trigger" aria-label={t("partF.switch")} aria-expanded={open} aria-controls={open ? id : undefined} disabled={disabled && !open} onClick={() => {
      if (open) setBrowse(false);
      else if (active) { setListing({ state: "loading" }); setSaveFailed(false); setBrowse(true); }
    }}>
      {active && <span className="partner-model-dot" aria-hidden="true" />}
      <span className="aiP-model-label">{active?.name}{ai?.model && <small> · {ai.model}</small>}</span><Icon name="chevronDown" size={12} />
    </button>
    {target && <div className="partner-model-popover" id={id} role="group" aria-label={t("partF.switch")}>
      <div className="partner-model-group-title">{target.name}{target.endpoint ? ` · ${t("partF.local")}` : ""}</div>
      {listing.state === "loading" && <small role="status">{t("aiSettings.fetching")}</small>}
      {listing.state === "ready" && listing.models.length === 0 && <small>{t("partF.noModels")}</small>}
      {listing.state === "ready" && listing.models.map(model => {
        const current = ai?.model === model.id;
        return <button type="button" key={model.id} className="partner-model-option" aria-pressed={current} disabled={disabled} title={model.id} onClick={() => void chooseModel(model.id)}>
          <span>{model.name || model.id}</span>{current && <span aria-hidden="true">✓</span>}
        </button>;
      })}
      {(listing.state === "error" || listing.state === "disconnected") && <small role="alert">{t("aiP.connectionFailed")}</small>}
      {ai && canSetPartnerReasoning(ai) && <label className="partner-model-reasoning">
        <input type="checkbox" checked={ai.partner_reasoning} disabled={disabled} onChange={event => {
          setSaveFailed(false);
          void onSave({ ...ai, partner_reasoning: event.target.checked }).then(saved => setSaveFailed(!saved));
        }} />{t("aiSettings.partnerReasoningTitle")}
      </label>}
      {saveFailed && <small role="alert">{t("settings.applyFailed", { message: "" }).replace(/[:：]\s*$/, "")}</small>}
      <div className="partner-model-others">
        <button type="button" className="partner-model-option" disabled={disabled} onClick={() => { setBrowse(false); onNew(); }}>{t("aiP.otherNew")}<Icon name="arrowRight" size={12} /></button>
        {active?.id === "chatgpt_plan" && <button type="button" className="partner-model-option" onClick={() => {setBrowse(false); onUsage();}}>{t("chatgptPlan.manage")}</button>}
      </div>
    </div>}
  </div>;
}
