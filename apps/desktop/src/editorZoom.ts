export type EditorZoomAction = "in" | "out" | "fit" | "inY" | "outY";
type ZoomHandler = (action: EditorZoomAction) => void;
const handlers = new WeakMap<Element, ZoomHandler>();

/** Register an editor root while mounted; focused descendants route zoom here. */
export function registerEditorZoom(root: Element, handler: ZoomHandler): () => void {
  handlers.set(root, handler);
  return () => { if (handlers.get(root) === handler) handlers.delete(root); };
}

function editorZoomHandler(focus: Element | null): ZoomHandler | undefined {
  for (let element = focus; element?.isConnected; element = element.parentElement) {
    const handler = handlers.get(element);
    if (handler) return handler;
  }
  return undefined;
}

/** Whether `focus` sits inside an editor that owns zoom (only the piano roll zooms vertically). */
export function hasEditorZoom(focus: Element | null): boolean {
  return editorZoomHandler(focus) !== undefined;
}

export function dispatchEditorZoom(action: EditorZoomAction, focus: Element | null, fallback: ZoomHandler): void {
  const handler = editorZoomHandler(focus);
  if (handler) handler(action);
  else fallback(action);
}

/**
 * Keyboard zoom: `+`/`-` zoom horizontally, and Option/Alt with the same keys zooms vertically,
 * mirroring the wheel (Cmd/Ctrl horizontal, Alt vertical). Option changes `key` on macOS
 * (`≠`, `–`), so the vertical chord is matched by physical key. On JIS layouts `+` is Shift+`;`.
 */
export function editorZoomActionForKey(
  event: Pick<KeyboardEvent, "key" | "code" | "altKey" | "shiftKey" | "metaKey" | "ctrlKey">,
): EditorZoomAction | undefined {
  if (event.altKey && !event.metaKey && !event.ctrlKey) {
    if (event.code === "Equal" || event.code === "NumpadAdd" || (event.code === "Semicolon" && event.shiftKey)
      || event.key === "+" || event.key === "=") return "inY";
    if (event.code === "Minus" || event.code === "NumpadSubtract" || event.key === "-") return "outY";
    return undefined;
  }
  if (event.key === "+" || event.key === "=") return "in";
  if (event.key === "-") return "out";
  return undefined;
}
