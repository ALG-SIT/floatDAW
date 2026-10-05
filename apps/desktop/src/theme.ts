/**
 * Light/dark appearance.
 *
 * The preference ("system" | "light" | "dark") lives in app settings
 * (`general.theme`). A copy is cached in localStorage so every window,
 * including plugin editor windows, paints the right palette before the
 * backend answers. The resolved theme is written to `data-theme` on <html>;
 * `theme.css` keys its dark palette off that attribute.
 */

export type ThemePreference = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";

export const THEME_PREFERENCES: readonly ThemePreference[] = ["system", "light", "dark"];
/** Dispatched on `window` whenever the resolved theme changes. */
export const THEME_CHANGE_EVENT = "float-theme-change";

const STORAGE_KEY = "float-theme-preference";
const DARK_QUERY = "(prefers-color-scheme: dark)";

let preference: ThemePreference = "system";
/** Bumped on every explicit apply so a slow startup settings read never overrides a newer choice. */
let applyGeneration = 0;

/** Coerces stored or IPC values to a known preference ("system" when unknown). */
export function parseThemePreference(value: unknown): ThemePreference {
  return value === "light" || value === "dark" || value === "system" ? value : "system";
}

/** Resolves a preference against the OS appearance. */
export function resolveTheme(pref: ThemePreference, systemDark: boolean): ResolvedTheme {
  if (pref === "system") return systemDark ? "dark" : "light";
  return pref;
}

function systemPrefersDark(): boolean {
  try {
    return typeof window !== "undefined" && typeof window.matchMedia === "function"
      && window.matchMedia(DARK_QUERY).matches;
  } catch {
    return false;
  }
}

/** The theme currently painted on the document. */
export function currentResolvedTheme(): ResolvedTheme {
  if (typeof document === "undefined") return "light";
  return document.documentElement.dataset.theme === "dark" ? "dark" : "light";
}

/** The preference most recently applied in this window. */
export function currentThemePreference(): ThemePreference {
  return preference;
}

function paint(): void {
  if (typeof document === "undefined") return;
  const resolved = resolveTheme(preference, systemPrefersDark());
  const root = document.documentElement;
  if (root.dataset.theme === resolved) return;
  root.dataset.theme = resolved;
  window.dispatchEvent(new CustomEvent<ResolvedTheme>(THEME_CHANGE_EVENT, { detail: resolved }));
}

/** Applies a preference to this window and caches it for other windows and the next launch. */
export function applyThemePreference(pref: ThemePreference): void {
  preference = parseThemePreference(pref);
  applyGeneration += 1;
  try {
    localStorage.setItem(STORAGE_KEY, preference);
  } catch {
    // Storage unavailable; the backend setting still persists the choice.
  }
  paint();
}

/**
 * Paints the cached preference, then follows OS appearance changes, changes
 * made in other windows, and the persisted app setting. Returns a disposer.
 */
export function installTheme(): () => void {
  if (typeof window === "undefined") return () => {};
  let cached: string | null = null;
  try {
    cached = localStorage.getItem(STORAGE_KEY);
  } catch {
    cached = null;
  }
  preference = parseThemePreference(cached);
  paint();

  const media = typeof window.matchMedia === "function" ? window.matchMedia(DARK_QUERY) : null;
  const onSystemChange = () => paint();
  media?.addEventListener?.("change", onSystemChange);

  const onStorage = (event: StorageEvent) => {
    if (event.key !== STORAGE_KEY) return;
    preference = parseThemePreference(event.newValue);
    paint();
  };
  window.addEventListener("storage", onStorage);

  let disposed = false;
  const generationAtInstall = applyGeneration;
  void (async () => {
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const loaded = await invoke<{ general?: { theme?: unknown } } | null>("get_app_settings");
      const stored = loaded?.general?.theme;
      if (!disposed && generationAtInstall === applyGeneration && stored !== undefined) applyThemePreference(parseThemePreference(stored));
    } catch {
      // Backend unavailable (tests, browser preview): keep the cached preference.
    }
  })();

  return () => {
    disposed = true;
    media?.removeEventListener?.("change", onSystemChange);
    window.removeEventListener("storage", onStorage);
  };
}
