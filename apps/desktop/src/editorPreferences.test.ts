// @vitest-environment jsdom

import { afterEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_SNAP_MODE_KEY,
  EDITOR_PREFERENCES_CHANGED_EVENT,
  FOLLOW_PLAYHEAD_KEY,
  readEditorPreferences,
  subscribeEditorPreferences,
  writeFollowPlayhead,
  writeSnapMode,
} from "./editorPreferences";

describe("editor preferences", () => {
  afterEach(() => {
    localStorage.clear();
    vi.restoreAllMocks();
  });

  it("uses existing snap storage and defaults to auto snap with follow enabled", () => {
    expect(readEditorPreferences()).toEqual({ snapMode: "auto", followPlayhead: true });

    localStorage.setItem(DEFAULT_SNAP_MODE_KEY, "1/8t");
    localStorage.setItem(FOLLOW_PLAYHEAD_KEY, "false");
    expect(readEditorPreferences()).toEqual({ snapMode: "1/8t", followPlayhead: false });
  });

  it("falls back safely for invalid persisted values or unavailable storage", () => {
    localStorage.setItem(DEFAULT_SNAP_MODE_KEY, "unsupported");
    localStorage.setItem(FOLLOW_PLAYHEAD_KEY, "not-a-boolean");
    expect(readEditorPreferences()).toEqual({ snapMode: "auto", followPlayhead: true });

    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => { throw new Error("storage unavailable"); });
    expect(readEditorPreferences()).toEqual({ snapMode: "auto", followPlayhead: true });
  });

  it("persists each change and publishes the complete preference snapshot", () => {
    const listener = vi.fn();
    const unsubscribe = subscribeEditorPreferences(listener);
    const received: Event[] = [];
    const onEvent = (event: Event) => received.push(event);
    window.addEventListener(EDITOR_PREFERENCES_CHANGED_EVENT, onEvent);
    try {
      expect(writeSnapMode("1/16")).toEqual({ snapMode: "1/16", followPlayhead: true });
      expect(writeFollowPlayhead(false)).toEqual({ snapMode: "1/16", followPlayhead: false });
      expect(localStorage.getItem(DEFAULT_SNAP_MODE_KEY)).toBe("1/16");
      expect(localStorage.getItem(FOLLOW_PLAYHEAD_KEY)).toBe("false");
      expect(listener).toHaveBeenLastCalledWith({ snapMode: "1/16", followPlayhead: false });
      expect(received).toHaveLength(2);
      expect((received[1] as CustomEvent).detail).toEqual({ snapMode: "1/16", followPlayhead: false });
    } finally {
      unsubscribe();
      window.removeEventListener(EDITOR_PREFERENCES_CHANGED_EVENT, onEvent);
    }
  });

  it("notifies subscribers when another window changes a preference", () => {
    const listener = vi.fn();
    const unsubscribe = subscribeEditorPreferences(listener);
    try {
      localStorage.setItem(FOLLOW_PLAYHEAD_KEY, "false");
      window.dispatchEvent(new StorageEvent("storage", { key: FOLLOW_PLAYHEAD_KEY }));
      expect(listener).toHaveBeenCalledWith({ snapMode: "auto", followPlayhead: false });
    } finally {
      unsubscribe();
    }
  });
});
