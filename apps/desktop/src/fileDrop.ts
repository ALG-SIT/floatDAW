/**
 * OS file drag-and-drop for the main webview.
 *
 * Tauri intercepts file drags before the page sees them, so HTML `drop` events are not a
 * reliable source of the drop position. Its own drag-drop events carry both the paths and the
 * position, which this module converts to CSS client coordinates. Outside Tauri (Vitest, the
 * floatui Chromium harness) subscribing is a no-op.
 */

export type FileDragEvent =
  | { type: "enter"; paths: string[]; x: number; y: number }
  | { type: "over"; x: number; y: number }
  | { type: "drop"; paths: string[]; x: number; y: number }
  | { type: "leave" };

/** Subscribes to file drags over the window; resolves to the unsubscribe function. */
export async function subscribeFileDrag(handler: (event: FileDragEvent) => void): Promise<() => void> {
  try {
    const { getCurrentWebview } = await import("@tauri-apps/api/webview");
    return await getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "leave") {
        handler({ type: "leave" });
        return;
      }
      // wry 0.55.1 wkwebview/drag_drop.rs forwards draggingLocation in NSPoints.
      // tauri-runtime-wry wraps those values in PhysicalPosition without scaling.
      // WebView2, in contrast, supplies physical client pixels.
      const scale = navigator.platform.startsWith("Mac") ? 1 : window.devicePixelRatio || 1;
      const x = payload.position.x / scale;
      const y = payload.position.y / scale;
      if (payload.type === "over") handler({ type: "over", x, y });
      else handler({ type: payload.type, paths: payload.paths, x, y });
    });
  } catch {
    return () => {};
  }
}

const AUDIO_EXTENSIONS = new Set(["wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "m4a", "mp4", "aac", "alac"]);
const MIDI_EXTENSIONS = new Set(["mid", "midi", "smf", "kar", "rmi"]);

/** Guesses the dragged kinds from extensions, for the hover hint only. */
export function draggedKinds(paths: string[]): { audio: boolean; midi: boolean } {
  let audio = false;
  let midi = false;
  for (const path of paths) {
    const extension = path.split(".").pop()?.toLowerCase() ?? "";
    if (AUDIO_EXTENSIONS.has(extension)) audio = true;
    if (MIDI_EXTENSIONS.has(extension)) midi = true;
  }
  return { audio, midi };
}
