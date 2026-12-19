import { useEffect, useState } from "react";
import { ACP_AGENTS, acpAgentLabel, type AcpAgent } from "../acp";
import { aiServices, providerKey, sameProvider, serviceConnected, type AiService, type PartnerAiSettings, type SetupTarget } from "../partnerProviders";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import { Icon } from "./Icon";
import "./settings/ai-partner-settings.css";

export function PartnerServiceChooser({ ai, connectionRevision, agents, disabled, choose, chooseAgent, setup }: { ai?: PartnerAiSettings; connectionRevision: number; agents: Partial<Record<AcpAgent, boolean>>; disabled: boolean; choose: (service: AiService) => void; chooseAgent: (agent: AcpAgent) => void; setup: (target?: SetupTarget) => void }) {
  const { t } = useI18n();
  const [snapshot, setSnapshot] = useState<{ ai: PartnerAiSettings | undefined; revision: number; services: AiService[] }>();
  useEffect(() => {
    let active = true;
    const services = aiServices(ai);
    void Promise.all(services.map(serviceConnected)).then(flags => { if (active) setSnapshot({ ai, revision: connectionRevision, services: services.filter((_, i) => flags[i]) }); });
    return () => { active = false; };
  }, [ai, connectionRevision]);
  const connected = snapshot && snapshot.ai === ai && snapshot.revision === connectionRevision ? snapshot.services : undefined;
  const external = ACP_AGENTS.filter(agent => agents[agent]);
  const accounts = connected?.filter(service => service.id === "chatgpt_plan") ?? [];
  const apis = connected?.filter(service => service.id !== "chatgpt_plan") ?? [];
  const setupGroup = (heading: MessageKey, entries: { target: SetupTarget; label: string }[]) => <section><h5>{t(heading)}</h5>{entries.map(({ target, label }) => <button className="aiP-setup-row" type="button" key={target} onClick={() => setup(target)}><span><strong>{label}</strong></span><Icon name="arrowRight" size={13} /></button>)}</section>;
  if (!connected) return <div className="aiP-chooser" role="status">{t("aiSettings.fetching")}</div>;
  if (!connected.length && !external.length) return <div className="aiP-chooser first">
    <h4>{t("aiP.connectAi")}</h4>
    {setupGroup("aiP.account", [{ target: "chatgpt_plan", label: "ChatGPT" }])}
    {setupGroup("aiP.api", [{ target: "open_ai", label: "OpenAI · Anthropic · Gemini" }, { target: "ollama", label: "Ollama · LM Studio" }, { target: "compatible", label: t("aiP.addCompatible") }])}
    {setupGroup("aiP.external", [{ target: "acp", label: "Codex · Claude Agent" }])}
  </div>;
  const cards = (services: AiService[]) => <div className="aiP-services">{services.map(service => <button type="button" disabled={disabled} key={providerKey(service.id)} className={`secondary${sameProvider(service.id, ai?.provider) ? " current" : ""}`} onClick={() => choose(service)}><strong>{service.name}</strong></button>)}</div>;
  return <div className="aiP-chooser">
    <h4>{t("aiP.who")}</h4>
    {!!connected.length && <section><h5>{t("aiP.models")}</h5>
      {!!accounts.length && <div className="aiP-service-group"><h6>{t("aiP.account")}</h6>{cards(accounts)}</div>}
      {!!apis.length && <div className="aiP-service-group"><h6>{t("aiP.api")}</h6>{cards(apis)}</div>}
    </section>}
    {!!external.length && <section><h5>{t("aiP.external")}</h5><div className="aiP-services">{external.map(agent => <button type="button" disabled={disabled} className="secondary" key={agent} onClick={() => chooseAgent(agent)}><strong>{acpAgentLabel(agent)}</strong></button>)}</div></section>}
    <button type="button" className="aiP-add" onClick={() => setup()}><Icon name="plus" size={14} /> {t("aiP.more")}</button>
  </div>;
}
