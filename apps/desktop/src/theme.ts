/**
 * Light/dark appearance.
 *
 * The preference ("system" | "light" | "dark") lives in app settings
 * (`general.theme`). A copy is cached in localStorage so every window,
 * including plugin editor windows, paints the right palette before the
 * backend answers. The resolved theme is written to `data-theme` on <html>;
 * `theme.css` keys its dark palette off that attribute.
 *
 * "System" is resolved from Tauri's native window theme where available
 * (macOS, Windows and Linux/GTK report it reliably, while some webviews such
 * as WebKitGTK do not always reflect it in `prefers-color-scheme`). Only the
 * main window may query it; it shares the result with plugin editor windows
 * through localStorage, and every window falls back to `prefers-color-scheme`.
 */

export type ThemePreference = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";

export const THEME_PREFERENCES: readonly ThemePreference[] = ["system", "light", "dark"];
/** Dispatched on `window` whenever the resolved theme changes. */
export const THEME_CHANGE_EVENT = "float-theme-change";

const STORAGE_KEY = "float-theme-preference";
/** OS appearance ("light" | "dark") as last reported to the main window by Tauri. */
const SYSTEM_STORAGE_KEY = "float-theme-system";
const DARK_QUERY = "(prefers-color-scheme: dark)";

let preference: ThemePreference = "system";
/** Bumped on every explicit apply so a slow startup settings read never overrides a newer choice. */
let applyGeneration = 0;
/** OS appearance from Tauri (main window) or shared by it (other windows); null when unknown. */
let nativeSystemDark: boolean | null = null;

/** The subset of Tauri's window API used here (main window only). */
export interface NativeThemeWindow {
  theme(): Promise<"light" | "dark" | null>;
  setTheme(theme: "light" | "dark" | null): Promise<void>;
  onThemeChanged(handler: (event: { payload: "light" | "dark" }) => void): Promise<() => void>;
}

let nativeWindow: NativeThemeWindow | null = null;

function parseSystemTheme(value: unknown): boolean | null {
  return value === "dark" ? true : value === "light" ? false : null;
}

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
  if (nativeSystemDark !== null) return nativeSystemDark;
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
  void syncNativeWindow();
}

/** Records the OS appearance reported by Tauri and shares it with other windows. */
function setNativeSystemDark(dark: boolean): void {
  nativeSystemDark = dark;
  try {
    localStorage.setItem(SYSTEM_STORAGE_KEY, dark ? "dark" : "light");
  } catch {
    // Other windows fall back to prefers-color-scheme.
  }
  paint();
}

/**
 * Forces the native window chrome (title bar) to the preference, or releases it
 * to the OS for "system" and then reads the OS appearance back. While a theme is
 * forced, the window reports the forced value, so it is not taken as the OS's.
 */
async function syncNativeWindow(): Promise<void> {
  const native = nativeWindow;
  if (!native) return;
  const pref = preference;
  try {
    await native.setTheme(pref === "system" ? null : pref);
  } catch {
    // Cosmetic only; the web content is already painted.
  }
  if (pref !== "system" || preference !== "system" || nativeWindow !== native) return;
  try {
    const dark = parseSystemTheme(await native.theme());
    if (dark !== null && preference === "system" && nativeWindow === native) setNativeSystemDark(dark);
  } catch {
    // Keep the prefers-color-scheme fallback.
  }
}

/** Connects the main window's native theme; returns a disposer. Exposed for tests. */
export async function attachNativeThemeWindow(native: NativeThemeWindow): Promise<() => void> {
  nativeWindow = native;
  let unlisten: (() => void) | null = null;
  try {
    unlisten = await native.onThemeChanged(({ payload }) => {
      const dark = parseSystemTheme(payload);
      if (dark !== null && preference === "system" && nativeWindow === native) setNativeSystemDark(dark);
    });
  } catch {
    unlisten = null;
  }
  await syncNativeWindow();
  return () => {
    if (nativeWindow === native) nativeWindow = null;
    unlisten?.();
  };
}

async function connectMainWindow(): Promise<(() => void) | null> {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return null;
  try {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    const current = getCurrentWindow();
    // Plugin editor windows have no window-theme permission; they use the shared value.
    if (current.label !== "main") return null;
    return await attachNativeThemeWindow(current);
  } catch {
    return null;
  }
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
  try {
    nativeSystemDark = parseSystemTheme(localStorage.getItem(SYSTEM_STORAGE_KEY));
  } catch {
    nativeSystemDark = null;
  }
  paint();

  const media = typeof window.matchMedia === "function" ? window.matchMedia(DARK_QUERY) : null;
  const onSystemChange = () => paint();
  media?.addEventListener?.("change", onSystemChange);

  const onStorage = (event: StorageEvent) => {
    if (event.key === STORAGE_KEY) {
      preference = parseThemePreference(event.newValue);
      paint();
    } else if (event.key === SYSTEM_STORAGE_KEY && nativeWindow === null) {
      nativeSystemDark = parseSystemTheme(event.newValue);
      paint();
    }
  };
  window.addEventListener("storage", onStorage);

  let disposed = false;
  let detachNative: (() => void) | null = null;
  void connectMainWindow().then((detach) => {
    if (disposed) detach?.();
    else detachNative = detach;
  });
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
    detachNative?.();
    media?.removeEventListener?.("change", onSystemChange);
    window.removeEventListener("storage", onStorage);
  };
}
