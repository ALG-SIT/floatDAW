import { useEffect, useState, type ReactNode } from "react";
import { PartnerChoices } from "./PartnerChoices";
import { useI18n } from "../i18n";
import {
  aiServices,
  listModels,
  reasoningCurrent,
  reasoningLevels,
  sameProvider,
  withReasoning,
  type AiModelInfo,
  type PartnerAiSettings,
} from "../partnerProviders";

import "./partner-redesign.css";

type Listing = { state: "loading" | "disconnected" | "error" } | { state: "ready"; models: AiModelInfo[] };

export function PartnerModelPicker({
  ai,
  disabled,
  onSave,
  onUsage,
  children,
}: {
  ai: PartnerAiSettings | undefined;
  disabled: boolean;
  onSave: (ai: PartnerAiSettings) => Promise<boolean>;
  onUsage: () => void;
  /** Extra menu rows shown after the model settings (for example the edit-sound switch). */
  children?: ReactNode;
}) {
  const { t } = useI18n();
  const [browse, setBrowse] = useState(false);
  const [listing, setListing] = useState<Listing>({ state: "loading" });
  const [saveFailed, setSaveFailed] = useState(false);
  const active = aiServices(ai).find((provider) => sameProvider(provider.id, ai?.provider));
  const target = browse ? active : undefined;

  const provider = target?.id;
  const endpoint = ai?.endpoint ?? target?.endpoint;
  useEffect(() => {
    if (!provider || !target) return;
    let current = true;
    void listModels({ ...target, endpoint: endpoint ?? null })
      .then((models) => {
        if (current) setListing({ state: "ready", models });
      })
      .catch(() => {
        if (current) setListing({ state: "error" });
      });
    return () => {
      current = false;
    };
  }, [provider, endpoint]);

  const info = ai && listing.state === "ready" ? listing.models.find((m) => m.id === ai.model)?.reasoning : undefined;
  const levels = ai && listing.state === "ready" ? reasoningLevels(listing.models, ai) : [];
  const save = async (next: PartnerAiSettings) => setSaveFailed(!(await onSave(next)));
  return (
    <PartnerChoices
      provider={active?.name ?? t("acp.model")}
      disabled={disabled}
      onOpen={(open) => {
        setBrowse(open);
        setSaveFailed(false);
        if (!open) setListing({ state: "loading" });
      }}
      model={{
        id: "model",
        current: ai?.model ?? "",
        options: listing.state === "ready" ? listing.models.map((m) => ({ value: m.id, name: m.name || m.id })) : [],
      }}
      configs={
        levels.length
          ? [
              {
                id: "effort",
                category: "thought_level",
                name: t("aiSettings.partnerReasoningTitle"),
                current: ai ? reasoningCurrent(ai, info) : "",
                options: levels.map((value) => ({ value, name: value })),
              },
            ]
          : []
      }
      onModel={(model) => {
        if (ai) void save({ ...ai, model });
      }}
      onConfig={(_, value) => {
        if (ai) void save(withReasoning(ai, value));
      }}
    >
      {listing.state === "loading" && <small role="status">{t("aiSettings.fetching")}</small>}
      {listing.state === "ready" && !listing.models.length && <small>{t("partF.noModels")}</small>}
      {listing.state === "error" && <small role="alert">{t("aiP.connectionFailed")}</small>}
      {saveFailed && <small role="alert">{t("settings.applyFailed", { message: "" })}</small>}
      {active?.id === "chatgpt_plan" && (
        <button type="button" className="partner-model-option" onClick={onUsage}>
          {t("chatgptPlan.manage")}
        </button>
      )}
      {children}
    </PartnerChoices>
  );
}
