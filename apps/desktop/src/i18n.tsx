import { createContext, useCallback, useContext, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { en } from "./locales/en";
import type { MessageKey } from "./locales/en";
import { ja } from "./locales/ja";
import { ko } from "./locales/ko";
import { de } from "./locales/de";

/** Supported UI languages. */
export type Language = "en" | "ja" | "ko" | "de";

const dictionaries: Record<Language, Record<MessageKey, string>> = { en, ja, ko, de };

/** Resolves a stored or OS locale string to a supported language. */
export function resolveLanguage(locale: string | null | undefined): Language {
  const source = locale ?? (typeof navigator !== "undefined" ? navigator.language : "en");
  const normalized = source.toLowerCase();
  if (normalized.startsWith("ja")) return "ja";
  if (normalized.startsWith("ko")) return "ko";
  if (normalized.startsWith("de")) return "de";
  return "en";
}

/** Interpolates {name} placeholders in a dictionary message. */
export function formatMessage(
  language: Language,
  key: MessageKey,
  vars?: Record<string, string | number>,
): string {
  let message: string = dictionaries[language][key] ?? en[key] ?? key;
  if (vars) {
    for (const [name, value] of Object.entries(vars)) {
      message = message.split(`{${name}}`).join(String(value));
    }
  }
  return message;
}

interface I18nContextValue {
  language: Language;
  setLanguage: (language: Language) => void;
  t: (key: MessageKey, vars?: Record<string, string | number>) => string;
}

const I18nContext = createContext<I18nContextValue>({
  language: "en",
  setLanguage: () => undefined,
  t: (key, vars) => formatMessage("en", key, vars),
});

/** Provides the active language and translation function to the UI tree. */
export function I18nProvider({
  children,
  initialLanguage,
}: {
  children: ReactNode;
  initialLanguage?: Language;
}) {
  const [language, setLanguage] = useState<Language>(initialLanguage ?? resolveLanguage(null));
  const t = useCallback(
    (key: MessageKey, vars?: Record<string, string | number>) => formatMessage(language, key, vars),
    [language],
  );
  const value = useMemo(() => ({ language, setLanguage, t }), [language, t]);
  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

/** Accesses the i18n context (falls back to English outside a provider). */
export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
