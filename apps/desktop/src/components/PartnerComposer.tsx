import { useEffect, useRef, type FormEvent, type KeyboardEvent, type ReactNode } from "react";
import { handleImeEnterKeyDown, imeCompositionEnded, imeCompositionInterrupted, imeCompositionStarted, imeConfirmationTaskEnded, imeEnterKeyUp, type ImeEnterState } from "../imeEnter";

interface PartnerComposerProps {
  className: string;
  fieldClassName: string;
  label: string;
  name?: string;
  value: string;
  placeholder: string;
  disabled?: boolean;
  canEnter?: boolean;
  autoResize?: boolean;
  textareaRef?: (element: HTMLTextAreaElement | null) => void;
  onChange: (value: string) => void;
  onSubmit: () => void;
  beforeSendKeyDown?: (event: KeyboardEvent<HTMLTextAreaElement>) => boolean;
  onFocus?: () => void;
  onBlur?: () => void;
  insideField?: ReactNode;
  children?: ReactNode;
}

/** Shared controlled composer and IME-safe Enter handling for every Partner backend. */
export function PartnerComposer({ className, fieldClassName, label, name, value, placeholder, disabled = false, canEnter = true, autoResize = false, textareaRef, onChange, onSubmit, beforeSendKeyDown, onFocus, onBlur, insideField, children }: PartnerComposerProps) {
  const composing = useRef(false);
  const focused = useRef(false);
  const enterState = useRef<ImeEnterState>("idle");
  const confirmationEpoch = useRef(0);
  const node = useRef<HTMLTextAreaElement | null>(null);
  useEffect(() => {
    const onPointerDown = (event: PointerEvent) => {
      if (node.current && event.target instanceof Node && !node.current.contains(event.target)) {
        enterState.current = imeCompositionInterrupted(enterState.current);
      }
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => document.removeEventListener("pointerdown", onPointerDown, true);
  }, []);
  useEffect(() => {
    if (!autoResize || !node.current) return;
    node.current.style.height = "auto";
    node.current.style.height = `${Math.min(node.current.scrollHeight, 132)}px`;
  }, [value, autoResize]);
  const submit = (event: FormEvent<HTMLFormElement>) => { event.preventDefault(); if (!disabled) onSubmit(); };
  return <form className={className} aria-label={label} onSubmit={submit}>
    <div className={fieldClassName}>
      <label><span className="sr-only">{label}</span><textarea
        ref={element => { node.current = element; textareaRef?.(element); }}
        name={name} rows={2} value={value} placeholder={placeholder} disabled={disabled}
        onFocus={() => { focused.current = true; onFocus?.(); }}
        onCompositionStart={() => { confirmationEpoch.current++; composing.current = true; enterState.current = imeCompositionStarted(); }}
        onCompositionEnd={() => {
          composing.current = false;
          enterState.current = focused.current ? imeCompositionEnded(enterState.current) : "idle";
          if (enterState.current === "awaiting-confirm") {
            const epoch = ++confirmationEpoch.current;
            window.setTimeout(() => { if (epoch === confirmationEpoch.current) enterState.current = imeConfirmationTaskEnded(enterState.current); }, 100);
          }
        }}
        onBlur={() => { confirmationEpoch.current++; focused.current = false; composing.current = false; enterState.current = "idle"; onBlur?.(); }}
        onChange={event => {
          onChange(event.target.value);
        }}
        onKeyDown={event => {
          if (composing.current && event.key !== "Enter" && (/^[0-9]$/.test(event.key) || event.key === " " || event.key === "ArrowDown" || event.key === "ArrowUp" || event.key === "Escape" || !event.nativeEvent.isComposing)) {
            enterState.current = imeCompositionInterrupted(enterState.current);
          }
          const result = handleImeEnterKeyDown(enterState.current, event.key, event.shiftKey, composing.current || event.nativeEvent.isComposing, event.nativeEvent.keyCode);
          enterState.current = result.state;
          if (result.suppress) { event.preventDefault(); return; }
          if (beforeSendKeyDown?.(event)) { event.preventDefault(); return; }
          if (event.key === "Enter" && !event.shiftKey && canEnter) { event.preventDefault(); onSubmit(); }
        }}
        onKeyUp={event => { enterState.current = imeEnterKeyUp(enterState.current, event.key); }}
      /></label>
      {insideField}
    </div>
    {children}
  </form>;
}
