import { SNAP_MODES, type SnapMode } from "./arrangementEditing";

export const EDITOR_PREFERENCES_CHANGED_EVENT = "float-editor-preferences-change";
export const DEFAULT_SNAP_MODE_KEY = "float-snap-mode";
export const FOLLOW_PLAYHEAD_KEY = "float-follow-playhead";

export interface EditorPreferences {
  snapMode: SnapMode;
  followPlayhead: boolean;
}

const DEFAULT_PREFERENCES: EditorPreferences = {
  snapMode: "auto",
  followPlayhead: true,
};

function storage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

export function readEditorPreferences(): EditorPreferences {
  const store = storage();
  if (!store) return { ...DEFAULT_PREFERENCES };
  try {
    const savedSnapMode = store.getItem(DEFAULT_SNAP_MODE_KEY);
    const savedFollowPlayhead = store.getItem(FOLLOW_PLAYHEAD_KEY);
    return {
      snapMode: savedSnapMode && SNAP_MODES.includes(savedSnapMode as SnapMode)
        ? savedSnapMode as SnapMode
        : DEFAULT_PREFERENCES.snapMode,
      followPlayhead: savedFollowPlayhead === "true"
        ? true
        : savedFollowPlayhead === "false"
          ? false
          : DEFAULT_PREFERENCES.followPlayhead,
    };
  } catch {
    return { ...DEFAULT_PREFERENCES };
  }
}

function publishPreferences(preferences: EditorPreferences): void {
  if (typeof window === "undefined") return;
  window.dispatchEvent(new CustomEvent<EditorPreferences>(EDITOR_PREFERENCES_CHANGED_EVENT, {
    detail: preferences,
  }));
}

export function writeSnapMode(snapMode: SnapMode): EditorPreferences {
  const preferences = { ...readEditorPreferences(), snapMode };
  try { storage()?.setItem(DEFAULT_SNAP_MODE_KEY, snapMode); } catch { /* best effort */ }
  publishPreferences(preferences);
  return preferences;
}

export function writeFollowPlayhead(followPlayhead: boolean): EditorPreferences {
  const preferences = { ...readEditorPreferences(), followPlayhead };
  try { storage()?.setItem(FOLLOW_PLAYHEAD_KEY, String(followPlayhead)); } catch { /* best effort */ }
  publishPreferences(preferences);
  return preferences;
}

export function subscribeEditorPreferences(listener: (preferences: EditorPreferences) => void): () => void {
  if (typeof window === "undefined") return () => undefined;
  const onPreferencesChange = (event: Event) => {
    const detail = (event as CustomEvent<EditorPreferences>).detail;
    listener(detail ?? readEditorPreferences());
  };
  const onStorageChange = (event: StorageEvent) => {
    if (event.key === DEFAULT_SNAP_MODE_KEY || event.key === FOLLOW_PLAYHEAD_KEY || event.key === null) {
      listener(readEditorPreferences());
    }
  };
  window.addEventListener(EDITOR_PREFERENCES_CHANGED_EVENT, onPreferencesChange);
  window.addEventListener("storage", onStorageChange);
  return () => {
    window.removeEventListener(EDITOR_PREFERENCES_CHANGED_EVENT, onPreferencesChange);
    window.removeEventListener("storage", onStorageChange);
  };
}
