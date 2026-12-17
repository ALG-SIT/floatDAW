const TEXT_INPUT_TYPES = new Set(["text", "search", "url", "tel", "email", "password", "number"]);

export function isTextEditingTarget(target: EventTarget | null): boolean {
  const node = target instanceof Element ? target : target instanceof Node ? target.parentElement : null;
  if (node?.closest("textarea")) return true;
  const input = node?.closest("input");
  if (input) return TEXT_INPUT_TYPES.has(input.type);
  // isContentEditable handles inheritance, plaintext-only, and nested false islands.
  return node instanceof HTMLElement && node.isContentEditable;
}

export function installDesktopContextMenu(doc: Document): void {
  // Capture also covers children that stop bubbling. Never stop delivery to DAW menus.
  doc.addEventListener("contextmenu", event => {
    if (!isTextEditingTarget(event.target)) event.preventDefault();
  }, true);
}

/** The native Edit menu delegates to the same focused surface as the physical key. */
export function selectAllFromNativeMenu(doc: Document): void {
  const target = doc.activeElement;
  if (!target) return;
  // Synthetic keys do not execute the WebView's native text editing default.
  if (isTextEditingTarget(target)) {
    doc.execCommand("selectAll");
    return;
  }
  target.dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true, ctrlKey: true }));
}
