/**
 * In-app drags of loop-library entries onto the timeline.
 *
 * Loop rows are dragged with pointer events instead of HTML drag and drop, because Tauri
 * intercepts webview drags for OS file drops. The events reuse the OS file-drag shape (CSS client
 * coordinates) so the timeline resolves the drop target with the same code path.
 */
import type { FileDragEvent } from "./fileDrop";

export type LoopDragEvent = Exclude<FileDragEvent, { type: "enter" }>
  | (Extract<FileDragEvent, { type: "enter" }> & { name: string; bpm?: number });
type Handler = (event: LoopDragEvent) => void;
const handlers = new Set<Handler>();

/** Subscribes to loop drags; returns the unsubscribe function. */
export function subscribeLoopDrag(handler: Handler): () => void {
  handlers.add(handler);
  return () => { handlers.delete(handler); };
}

export function emitLoopDrag(event: LoopDragEvent) {
  handlers.forEach(handler => handler(event));
}
