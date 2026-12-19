import { invoke } from "@tauri-apps/api/core";
import type { MessageKey } from "./locales/en";
import type { AppSettings, CompatibleAiProvider } from "./types";

export type PartnerAiSettings = NonNullable<AppSettings["ai"]>;
export type AiProviderId = NonNullable<PartnerAiSettings["provider"]>;
export type CredentialSource = "missing" | "session" | "keychain" | "development_env";
/** Slider positions for one model, as reported by the backend (`ai_reasoning.rs`); empty means nothing can be sent. */
export interface ReasoningLevels { levels: string[]; default?: string | null }
export interface AiModelInfo { id: string; name?: string; reasoning?: ReasoningLevels }

export const DEFAULT_AI: PartnerAiSettings = {
  provider: null, endpoint: null, model: null, timeout_seconds: null,
  partner_reasoning: false,
};

export const AI_PROVIDERS = [
  { id: "chatgpt_plan", name: "ChatGPT", endpoint: null },
  { id: "open_ai", name: "OpenAI", endpoint: null },
  { id: "anthropic", name: "Anthropic", endpoint: null },
  { id: "gemini", name: "Gemini", endpoint: null },
  { id: "ollama", name: "Ollama", endpoint: "http://127.0.0.1:11434" },
  { id: "lm_studio", name: "LM Studio", endpoint: "http://127.0.0.1:1234" },

] as const satisfies readonly { id: AiProviderId; name: string; endpoint: string | null }[];

export type BuiltinProviderId = Extract<AiProviderId, string>;
export type SetupTarget = BuiltinProviderId | "compatible" | "acp";
export function compatibleDetails(provider: CompatibleAiProvider) {
  return "open_ai_compatible" in provider ? provider.open_ai_compatible : provider.anthropic_compatible;
}
export function providerKey(provider: AiProviderId) {
  if (typeof provider === "string") return provider;
  const { id, endpoint } = compatibleDetails(provider);
  return `${"open_ai_compatible" in provider ? "openai" : "anthropic"}:${id}:${endpoint}`;
}
export const sameProvider = (a?: AiProviderId | null, b?: AiProviderId | null) => Boolean(a && b && providerKey(a) === providerKey(b));
export type AiService = { id: AiProviderId; name: string; endpoint: string | null; method: MessageKey };
export function aiServices(ai?: PartnerAiSettings): AiService[] {
  return [...AI_PROVIDERS.map(provider => ({ ...provider,
    endpoint: provider.id === "ollama" || provider.id === "lm_studio"
      ? ai?.local_endpoints?.[provider.id] ?? (ai?.provider === provider.id ? ai.endpoint : null) ?? provider.endpoint
      : null,
    method: provider.id === "chatgpt_plan" ? "aiP.account" : provider.endpoint ? "partF.local" : "aiSettings.apiKey",
  } as const)), ...(ai?.connections ?? []).map(({ provider, name }) => ({ id: provider, name,
    endpoint: compatibleDetails(provider).endpoint,
    method: "open_ai_compatible" in provider ? "aiP.openCompat" : "aiP.anthCompat",
  } as const))];
}
export function withAiProvider(ai: PartnerAiSettings, provider: AiProviderId | null): PartnerAiSettings {
  if (sameProvider(ai.provider, provider)) return ai;
  const local_endpoints = { ...ai.local_endpoints };
  if ((ai.provider === "ollama" || ai.provider === "lm_studio") && ai.endpoint && !local_endpoints[ai.provider]) local_endpoints[ai.provider] = ai.endpoint;
  return { ...ai, local_endpoints, provider, endpoint: aiServices(ai).find(item => sameProvider(item.id, provider))?.endpoint ?? null, model: "", partner_reasoning: false, partner_effort: undefined };
}
export const listModels = (service: AiService, options?: { testSecret?: string; retryCredential?: boolean }) => invoke<AiModelInfo[]>("list_ai_models", { provider: service.id, endpoint: service.endpoint, timeoutSeconds: 8, ...options });
export async function serviceConnected(service: AiService): Promise<boolean> {
  try {
    if (service.id === "chatgpt_plan") {
      const status = await invoke<{ signedIn: boolean; planAllowed: boolean }>("chatgpt_plan_status");
      return status.signedIn && status.planAllowed;
    }
    if (service.endpoint) return (await listModels(service)).length > 0;
    const source = await invoke<CredentialSource>("ai_secret_source", { provider: service.id });
    return source === "keychain" || source === "session" || source === "development_env";
  } catch { return false; }
}

const EFFORTS = ["off", "minimal", "low", "medium", "high", "xhigh", "max"] as const;
const asEffort = (value: unknown) => EFFORTS.find(item => item === value);

/** Slider positions the selected model accepts, or none when the model has no reasoning control to send. */
export function reasoningLevels(models: AiModelInfo[], ai: PartnerAiSettings): string[] {
  return models.find(item => item.id === ai.model)?.reasoning?.levels ?? [];
}
/** The slider position that matches the saved setting, falling back to the model's own default. */
export function reasoningCurrent(ai: PartnerAiSettings, info: ReasoningLevels | undefined): string {
  const levels = info?.levels ?? [];
  const effort = ai.partner_effort;
  if (effort && levels.includes(effort)) return effort;
  if (ai.partner_reasoning && !effort) {
    if (levels.includes("on")) return "on";
    if (levels.includes("medium")) return "medium";
  }
  return info?.default && levels.includes(info.default) ? info.default : levels[0] ?? "";
}
/** Settings that carry one slider position: the boolean stays for older builds, the level is stored beside it. */
export function withReasoning(ai: PartnerAiSettings, value: string): PartnerAiSettings {
  return { ...ai, partner_reasoning: value !== "off", partner_effort: value === "on" ? undefined : asEffort(value) };
}

export function saveApiChoice(ai: PartnerAiSettings) {
  if (!ai.provider || !ai.model) return;
  try {
    localStorage.setItem(`floatdaw.partner.choice.${providerKey(ai.provider)}`, JSON.stringify({model:ai.model, enabled:ai.partner_reasoning, effort:ai.partner_effort}));
  } catch { /* current settings still persist */ }
}
export function selectApiService(ai: PartnerAiSettings, service: AiService, models: AiModelInfo[]) {
  const next = { ...withAiProvider(ai, service.id) };
  let model = next.model;
  if (!model) {
    try {
      const saved = JSON.parse(localStorage.getItem(`floatdaw.partner.choice.${providerKey(service.id)}`) ?? "null");
      if (typeof saved?.model === "string" && models.some(item => item.id === saved.model)) {
        model = saved.model;
        next.partner_reasoning = saved.enabled === true;
        next.partner_effort = asEffort(saved.effort);
      }
    } catch { /* use first advertised model */ }
  }
  return {...next, endpoint:service.endpoint, model:models.find(item => item.id === model)?.id ?? models[0]?.id};
}
