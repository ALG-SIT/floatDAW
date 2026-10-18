/** Handles text undo in the window that received a native Edit menu action. */
export function handleNativeTextEdit(action: string): boolean {
  if (action !== "edit.undo" && action !== "edit.redo") return false;
  const target = document.activeElement;
  if (!(target instanceof HTMLElement)) return false;
  const textInput = target instanceof HTMLInputElement
    && ["text", "search", "email", "url", "tel", "password", "number"].includes(target.type);
  if (!textInput && !(target instanceof HTMLTextAreaElement)
    && !target.closest('[contenteditable="true"]')) return false;
  document.execCommand(action === "edit.undo" ? "undo" : "redo");
  return true;
}
