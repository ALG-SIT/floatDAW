import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { en } from "./locales/en";
import type { MessageKey } from "./locales/en";
import { fr } from "./locales/fr";
import { ja } from "./locales/ja";
import { ko } from "./locales/ko";
import { pt } from "./locales/pt";
import { es } from "./locales/es";
import { da } from "./locales/da";
import { nl } from "./locales/nl";
import { de } from "./locales/de";
import { it } from "./locales/it";
import { nb } from "./locales/nb";
import { sv } from "./locales/sv";
import { tr } from "./locales/tr";
import { vi } from "./locales/vi";
import { zhHans } from "./locales/zh-Hans";
import { zhHant } from "./locales/zh-Hant";
import type { AppSettings } from "./types";

/** Supported UI languages as BCP 47 tags, usable directly with `Intl` APIs. */
export type Language =
  | "en"
  | "fr"
  | "ja"
  | "ko"
  | "pt"
  | "es"
  | "da"
  | "nl"
  | "de"
  | "it"
  | "nb"
  | "sv"
  | "tr"
  | "vi"
  | "zh-Hans"
  | "zh-Hant";

const dictionaries: Record<Language, Record<MessageKey, string>> = {
  en,
  fr,
  ja,
  ko,
  pt,
  es,
  da,
  nl,
  de,
  it,
  nb,
  sv,
  tr,
  vi,
  "zh-Hans": zhHans,
  "zh-Hant": zhHant,
};

/** Language choices in display order, each labelled with its own name (autonym). */
export const LANGUAGE_OPTIONS: ReadonlyArray<{ code: Language; nativeName: string }> = [
  { code: "en", nativeName: "English" },
  { code: "fr", nativeName: "Français" },
  { code: "ja", nativeName: "日本語" },
  { code: "ko", nativeName: "한국어" },
  { code: "pt", nativeName: "Português" },
  { code: "es", nativeName: "Español" },
  { code: "da", nativeName: "Dansk" },
  { code: "nl", nativeName: "Nederlands" },
  { code: "de", nativeName: "Deutsch" },
  { code: "it", nativeName: "Italiano" },
  { code: "nb", nativeName: "Norsk" },
  { code: "sv", nativeName: "Svenska" },
  { code: "tr", nativeName: "Türkçe" },
  { code: "vi", nativeName: "Tiếng Việt" },
  { code: "zh-Hans", nativeName: "简体中文" },
  { code: "zh-Hant", nativeName: "繁體中文" },
];

/** Returns the dictionary for a language (exposed for completeness tests). */
export function dictionaryFor(language: Language): Record<MessageKey, string> {
  return dictionaries[language];
}

/** Resolves a stored or OS locale string (e.g. `pt-BR`, `zh_TW.UTF-8`) to a supported language. */
export function resolveLanguage(locale: string | null | undefined): Language {
  const source = locale ?? (typeof navigator !== "undefined" ? navigator.language : "en");
  const subtags = source.toLowerCase().split(/[.@]/)[0].split(/[-_]/);
  const primary = subtags[0];
  if (primary === "zh") {
    const traditional = subtags.slice(1).some((tag) => ["hant", "tw", "hk", "mo"].includes(tag));
    return traditional ? "zh-Hant" : "zh-Hans";
  }
  if (primary === "no" || primary === "nn" || primary === "nb") return "nb";
  const direct = LANGUAGE_OPTIONS.find((option) => option.code === primary);
  return direct ? direct.code : "en";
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

/** 操作レベル。`friendly`=かんたん、`technical`=詳細（保存値は `AppSettings.general.terminology_mode`）。 */
export type TerminologyMode = AppSettings["general"]["terminology_mode"];

interface I18nContextValue {
  language: Language;
  setLanguage: (language: Language) => void;
  t: (key: MessageKey, vars?: Record<string, string | number>) => string;
  /** 現在の操作レベル。 */
  terminologyMode: TerminologyMode;
  /** 詳細モードなら true。説明文を出さない・応用項目を出す判断はこれで行う。 */
  isAdvanced: boolean;
  setTerminologyMode: (mode: TerminologyMode) => void;
  /**
   * 操作説明・機能説明・空状態の案内など「説明文」専用の翻訳関数。
   * 詳細モードでは空文字を返すので、呼び出し側は空なら描画しない（または `||` で省く）。
   * エラー・検証メッセージ、aria 属性（読み上げ用）には使わず `t` を使う。
   */
  th: (key: MessageKey, vars?: Record<string, string | number>) => string;
}

const I18nContext = createContext<I18nContextValue>({
  language: "en",
  setLanguage: () => undefined,
  t: (key, vars) => formatMessage("en", key, vars),
  terminologyMode: "friendly",
  isAdvanced: false,
  setTerminologyMode: () => undefined,
  th: (key, vars) => formatMessage("en", key, vars),
});

/** Provides the active language and translation function to the UI tree. */
export function I18nProvider({
  children,
  initialLanguage,
  initialTerminologyMode,
}: {
  children: ReactNode;
  initialLanguage?: Language;
  initialTerminologyMode?: TerminologyMode;
}) {
  const [language, setLanguageState] = useState<Language>(initialLanguage ?? resolveLanguage(null));
  const [terminologyMode, setTerminologyModeState] = useState<TerminologyMode>(initialTerminologyMode ?? "friendly");
  const userChangedRef = useRef(false);
  const userChangedModeRef = useRef(initialTerminologyMode !== undefined);

  const setTerminologyMode = useCallback((mode: TerminologyMode) => {
    userChangedModeRef.current = true;
    setTerminologyModeState(mode);
  }, []);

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
        if (cancelled) return;
        if (!userChangedRef.current && loaded?.general?.language) {
          setLanguageState(resolveLanguage(loaded.general.language));
        }
        // 起動直後から保存済みの操作レベルで描画し、詳細モードで説明文が一瞬出るのを避ける。
        const savedMode = loaded?.general?.terminology_mode;
        if (!userChangedModeRef.current && (savedMode === "friendly" || savedMode === "technical")) {
          setTerminologyModeState(savedMode);
        }
      } catch {
        // Backend unavailable (e.g. test environment or startup)
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [initialLanguage]);

  useEffect(() => {
    if (typeof document !== "undefined") document.documentElement.lang = language;
  }, [language]);

  const t = useCallback(
    (key: MessageKey, vars?: Record<string, string | number>) => formatMessage(language, key, vars),
    [language],
  );
  const isAdvanced = terminologyMode === "technical";
  const th = useCallback(
    (key: MessageKey, vars?: Record<string, string | number>) => (isAdvanced ? "" : formatMessage(language, key, vars)),
    [language, isAdvanced],
  );
  const value = useMemo(
    () => ({ language, setLanguage, t, terminologyMode, isAdvanced, setTerminologyMode, th }),
    [language, setLanguage, t, terminologyMode, isAdvanced, setTerminologyMode, th],
  );
  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

/** Accesses the i18n context (falls back to English outside a provider). */
export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
