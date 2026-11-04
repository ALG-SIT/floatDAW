import { useEffect, useRef } from "react";
import type { KeyboardEvent, RefObject } from "react";

export interface UseModalFocusOptions {
  open?: boolean;
  onEscape?: () => void;
  initialFocusRef?: RefObject<HTMLElement | null>;
}

/** Keeps keyboard focus inside an open modal and restores it to the opener on close. */
export function useModalFocus({ open = true, onEscape, initialFocusRef }: UseModalFocusOptions = {}) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const composing = useRef(false);

  useEffect(() => {
    const dialog = dialogRef.current;
    const start = () => { composing.current = true; };
    const end = () => { composing.current = false; };
    dialog?.addEventListener("compositionstart", start);
    dialog?.addEventListener("compositionend", end);
    dialog?.addEventListener("focusout", end);
    return () => {
      end();
      dialog?.removeEventListener("compositionstart", start);
      dialog?.removeEventListener("compositionend", end);
      dialog?.removeEventListener("focusout", end);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const initialFocus = initialFocusRef?.current
      ?? dialogRef.current?.querySelector<HTMLElement>("button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), [tabindex='0']")
      ?? dialogRef.current;
    initialFocus?.focus();
    return () => {
      if (previousFocus?.isConnected) previousFocus.focus();
    };
  }, [open, initialFocusRef]);

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    // Prevent application-level transport and editing shortcuts from escaping a modal.
    event.stopPropagation();
    if (event.key === "Escape") {
      if (composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
      event.preventDefault();
      onEscape?.();
      return;
    }
    if (event.key !== "Tab") return;

    const focusable = Array.from(dialogRef.current?.querySelectorAll<HTMLElement>(
      "button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), a[href], [tabindex='0']",
    ) ?? []).filter((element) => !element.hasAttribute("hidden") && element.getAttribute("aria-hidden") !== "true");
    if (focusable.length === 0) {
      event.preventDefault();
      dialogRef.current?.focus();
      return;
    }
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && (document.activeElement === first || !dialogRef.current?.contains(document.activeElement))) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (document.activeElement === last || !dialogRef.current?.contains(document.activeElement))) {
      event.preventDefault();
      first.focus();
    }
  };

  return { dialogRef, onKeyDown };
}
