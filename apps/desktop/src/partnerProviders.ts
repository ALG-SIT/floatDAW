import type { AppSettings } from "./types";

export type PartnerAiSettings = NonNullable<AppSettings["ai"]>;
export type AiProviderId = NonNullable<PartnerAiSettings["provider"]>;
export type CredentialSource = "missing" | "session" | "keychain" | "development_env";
export interface AiModelInfo { id: string; name?: string }

export const AI_PROVIDERS = [
  { id: "ollama", name: "Ollama", endpoint: "http://127.0.0.1:11434" },
  { id: "lm_studio", name: "LM Studio", endpoint: "http://127.0.0.1:1234" },
  { id: "gemini", name: "Gemini", endpoint: null },
  { id: "chatgpt_plan", name: "ChatGPT plan", endpoint: null },
] as const satisfies readonly { id: AiProviderId; name: string; endpoint: string | null }[];

export function withAiProvider(ai: PartnerAiSettings, provider: AiProviderId | null): PartnerAiSettings {
  if (ai.provider === provider) return ai;
  return { ...ai, provider, endpoint: AI_PROVIDERS.find(item => item.id === provider)?.endpoint ?? null, model: "" };
}

/** Only offer the existing binary control where the Partner transport and model support it. */
export function canSetPartnerReasoning(ai: PartnerAiSettings): boolean {
  if (!ai.model) return false;
  if (ai.provider === "lm_studio") return /(?:^|[/_-])qwen3(?:[._:-]|$)/i.test(ai.model);
  if (ai.provider === "ollama") return /^(?:[^/]+\/)*(?:qwen3(?:[._:-]|$)|deepseek-r1(?:[:\-]|$))/i.test(ai.model);
  return false;
}
