import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { en } from "./locales/en";
import type { MessageKey } from "./locales/en";
import { ja } from "./locales/ja";
import { ko } from "./locales/ko";
import { de } from "./locales/de";
import type { AppSettings } from "./types";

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
  const [language, setLanguageState] = useState<Language>(initialLanguage ?? resolveLanguage(null));
  const userChangedRef = useRef(false);

  const setLanguage = useCallback((newLang: Language) => {
    userChangedRef.current = true;
    setLanguageState(newLang);
  }, []);

  useEffect(() => {
    if (initialLanguage) return;

    let cancelled = false;
    (async () => {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const loaded = await invoke<AppSettings>("get_app_settings");
        if (!cancelled && !userChangedRef.current && loaded?.general?.language) {
          setLanguageState(resolveLanguage(loaded.general.language));
        }
      } catch {
        // Backend unavailable (e.g. test environment or startup)
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [initialLanguage]);

  const t = useCallback(
    (key: MessageKey, vars?: Record<string, string | number>) => formatMessage(language, key, vars),
    [language],
  );
  const value = useMemo(() => ({ language, setLanguage, t }), [language, setLanguage, t]);
  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

/** Accesses the i18n context (falls back to English outside a provider). */
export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
