import type { MessageKey } from "./locales/en";

/** A failed Partner request as the panel shows it: a short localized sentence and, when the cause is not one we name, the original code in small print. */
export interface PartnerFailure {
  key: MessageKey;
  /** Original error code or provider detail, shown small under the sentence. */
  code?: string;
  /** True when the ChatGPT usage settings can lift the failure. */
  manageUsage?: boolean;
}

/**
 * Maps a backend error string to what the panel says. Usage limits, expired sign-in and network
 * failures get their own sentence; anything else is "the AI failed to respond" plus the code.
 */
export function describePartnerFailure(raw: string): PartnerFailure {
  const text = raw.toLowerCase();
  if (text.includes("cancelled")) return { key: "ai.errorCancelled" };
  if (text.includes("subscription_sharing_usage_limit_exceeded")) return { key: "chatgptPlan.limit", manageUsage: true };
  if (/status 429|rate.?limit|usage.?limit|quota|insufficient_quota/.test(text)) return { key: "ai.errorRateLimit" };
  if (/status 40[13]|unauthori[sz]ed|invalid.?api.?key|authentication|token.{0,12}expired|login required|not signed in/.test(text)) return { key: "acp.loginRequired" };
  if (/timeout|timed out|connection refused|error sending request|network|dns|unreachable/.test(text)) return { key: "ai.errorTimeout" };
  const detail = raw.replace(/^(error:\s*)?partner model request failed:\s*/i, "").trim();
  const code = /\b[a-z][a-z0-9]*(?:_[a-z0-9]+)+\b/.exec(detail)?.[0]
    ?? (/status (\d{3})/.exec(detail) ? `HTTP ${/status (\d{3})/.exec(detail)?.[1]}` : detail.slice(0, 120));
  return { key: "ai.errorRequest", code: code || undefined };
}
