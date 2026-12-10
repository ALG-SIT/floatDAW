export type EditorZoomAction = "in" | "out" | "fit";
type ZoomHandler = (action: EditorZoomAction) => void;
const handlers = new WeakMap<Element, ZoomHandler>();

/** Register an editor root while mounted; focused descendants route zoom here. */
export function registerEditorZoom(root: Element, handler: ZoomHandler): () => void {
  handlers.set(root, handler);
  return () => { if (handlers.get(root) === handler) handlers.delete(root); };
}

export function dispatchEditorZoom(action: EditorZoomAction, focus: Element | null, fallback: ZoomHandler): void {
  for (let element = focus; element?.isConnected; element = element.parentElement) {
    const handler = handlers.get(element);
    if (handler) { handler(action); return; }
  }
  fallback(action);
}
