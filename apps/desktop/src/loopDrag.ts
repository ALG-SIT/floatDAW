/**
 * In-app drags of loop-library entries onto the timeline.
 *
 * Loop rows are dragged with pointer events instead of HTML drag and drop, because Tauri
 * intercepts webview drags for OS file drops. The events reuse the OS file-drag shape (CSS client
 * coordinates) so the timeline resolves the drop target with the same code path.
 */
import type { FileDragEvent } from "./fileDrop";

type Handler = (event: FileDragEvent) => void;
const handlers = new Set<Handler>();

/** Subscribes to loop drags; returns the unsubscribe function. */
export function subscribeLoopDrag(handler: Handler): () => void {
  handlers.add(handler);
  return () => { handlers.delete(handler); };
}

export function emitLoopDrag(event: FileDragEvent) {
  handlers.forEach(handler => handler(event));
}
