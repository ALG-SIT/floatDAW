import { useEffect, useId, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { AI_PROVIDERS, canSetPartnerReasoning, withAiProvider, type AiModelInfo, type AiProviderId, type CredentialSource, type PartnerAiSettings } from "../partnerProviders";
import { Icon } from "./Icon";
import "./partner-redesign.css";

type Listing = { state: "loading" | "disconnected" | "error" } | { state: "ready"; models: AiModelInfo[] };

export function PartnerModelPicker({ ai, disabled, onSave, onSettings }: {
  ai: PartnerAiSettings | undefined;
  disabled: boolean;
  onSave: (ai: PartnerAiSettings) => Promise<boolean>;
  onSettings: (provider?: AiProviderId) => void;
}) {
  const { t } = useI18n();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [browse, setBrowse] = useState<AiProviderId | null>(null);
  const [listing, setListing] = useState<Listing>({ state: "loading" });
  const [saveFailed, setSaveFailed] = useState(false);
  const active = AI_PROVIDERS.find(provider => provider.id === ai?.provider);
  const target = AI_PROVIDERS.find(provider => provider.id === browse);
  const endpoint = browse === active?.id ? ai?.endpoint ?? target?.endpoint : target?.endpoint;
  const open = browse !== null;

  const show = (provider: AiProviderId) => {
    setListing({ state: "loading" });
    setSaveFailed(false);
    setBrowse(provider);
  };
  useEffect(() => {
    if (!target) return;
    let current = true;
    void (async () => {
      try {
        const connected = target.id === "chatgpt_plan"
          ? await invoke<{ signedIn: boolean; planAllowed: boolean }>("chatgpt_plan_status").then(status => status.signedIn && status.planAllowed)
          : target.endpoint || await invoke<CredentialSource>("ai_secret_source", { provider: target.id }) !== "missing";
        if (!connected) {
          if (current) setListing({ state: "disconnected" });
          return;
        }
        const models = await invoke<AiModelInfo[]>("list_ai_models", { provider: target.id, endpoint: endpoint ?? null, timeoutSeconds: 8 });
        if (current) setListing({ state: "ready", models });
      } catch {
        if (current) setListing({ state: "error" });
      }
    })();
    return () => { current = false; };
  }, [target, endpoint]);

  useEffect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setBrowse(null);
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  const chooseModel = async (model: string) => {
    if (!ai || !target || disabled) return;
    const next = { ...withAiProvider(ai, target.id), model };
    if (await onSave(next)) {
      setBrowse(null);
      trigger.current?.focus();
    } else setSaveFailed(true);
  };
  return <div className="partner-model-picker" ref={root} onBlur={event => {
    if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setBrowse(null);
  }} onKeyDown={event => {
    if (event.key === "Escape" && open) {
      event.preventDefault();
      event.stopPropagation();
      trigger.current?.focus();
      setBrowse(null);
    }
  }}>
    <button ref={trigger} type="button" className="partner-model-trigger" aria-label={t("partF.switch")} aria-expanded={open} aria-controls={open ? id : undefined} disabled={disabled && !open} onClick={() => {
      if (open) setBrowse(null);
      else if (active) show(active.id);
      else onSettings();
    }}>
      {active && <span className="partner-model-dot" aria-hidden="true" />}
      <span>{ai?.model || active?.name || t("partF.settings")}</span><Icon name="chevronDown" size={12} />
    </button>
    {target && <div className="partner-model-popover" id={id} role="group" aria-label={t("partF.switch")}>
      <div className="partner-model-group-title">{target.name}{target.endpoint ? ` · ${t("partF.local")}` : ""}</div>
      {listing.state === "loading" && <small role="status">{t("aiSettings.fetching")}</small>}
      {listing.state === "ready" && listing.models.length === 0 && <small>{t("partF.noModels")}</small>}
      {listing.state === "ready" && listing.models.map(model => {
        const current = ai?.provider === target.id && ai.model === model.id;
        return <button type="button" key={model.id} className="partner-model-option" aria-pressed={current} disabled={disabled} title={model.id} onClick={() => void chooseModel(model.id)}>
          <span>{model.name || model.id}</span>{current && <span aria-hidden="true">✓</span>}
        </button>;
      })}
      {(listing.state === "error" || listing.state === "disconnected") && <button type="button" className="partner-model-option" onClick={() => onSettings(target.id)}>{t("partF.connect")}</button>}
      {ai && target.id === ai.provider && canSetPartnerReasoning(ai) && <label className="partner-model-reasoning">
        <input type="checkbox" checked={ai.partner_reasoning} disabled={disabled} onChange={event => {
          setSaveFailed(false);
          void onSave({ ...ai, partner_reasoning: event.target.checked }).then(saved => setSaveFailed(!saved));
        }} />{t("aiSettings.partnerReasoningTitle")}
      </label>}
      {saveFailed && <small role="alert">{t("settings.applyFailed", { message: "" }).replace(/[:：]\s*$/, "")}</small>}
      <div className="partner-model-others">
        {AI_PROVIDERS.filter(provider => provider.id !== browse).map(provider => <button type="button" key={provider.id} className="partner-model-option" disabled={disabled} onClick={() => show(provider.id)}><span>{provider.name}</span><Icon name="arrowRight" size={12} /></button>)}
      </div>
      <button type="button" className="partner-model-option partner-model-settings" onClick={() => onSettings()}><Icon name="settings" size={14} /><span>{t("partF.settings")}</span></button>
    </div>}
  </div>;
}
