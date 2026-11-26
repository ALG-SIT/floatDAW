import type { MessageKey } from "../locales/en";
import { useI18n } from "../i18n";
import { AI_PROVIDERS, type AiProviderId } from "../partnerProviders";
import { Icon } from "./Icon";

const examples = ["partner.suggestion.chorus", "partner.suggestion.mixCheck", "partner.suggestion.drums"] as const;

export function PartnerSuggestions({ onPrompt }: { onPrompt: (key: MessageKey) => void }) {
  const { t } = useI18n();
  return <div className="partner-suggestions" role="group" aria-label={t("partner.suggestionsLabel")}>
    {examples.map(key => <button key={key} type="button" className="partner-suggestion" onClick={() => onPrompt(key)}>{t(key)}</button>)}
  </div>;
}

export function PartnerSetup({ onSettings, onExternal, onPrompt }: {
  onSettings: (provider?: AiProviderId) => void;
  onExternal: () => void;
  onPrompt: (key: MessageKey) => void;
}) {
  const { t } = useI18n();
  const local = AI_PROVIDERS.filter(provider => provider.endpoint);
  const cloud = AI_PROVIDERS.find(provider => !provider.endpoint);
  return <section className="partner-setup">
    <p>{t("partF.setup")}</p>
    <button type="button" className="partner-setup-card" onClick={() => onSettings(local[0]?.id)}>
      <Icon name="audio" /><span><strong>{local.map(provider => provider.name).join(" / ")}</strong><small>{t("partF.localBody")}</small></span><Icon name="arrowRight" size={14} />
    </button>
    {cloud && <button type="button" className="partner-setup-card" onClick={() => onSettings(cloud.id)}>
      <Icon name="target" /><span><strong>{cloud.name}</strong><small>{t("partF.cloudBody")}</small></span><Icon name="arrowRight" size={14} />
    </button>}
    <button type="button" className="partner-setup-card" onClick={onExternal}>
      <Icon name="partner" /><span><strong>ACP</strong><small>{t("partF.acpBody")}</small></span><Icon name="arrowRight" size={14} />
    </button>
    <h3>{t("partner.suggestionsLabel")}</h3><PartnerSuggestions onPrompt={onPrompt} />
  </section>;
}
