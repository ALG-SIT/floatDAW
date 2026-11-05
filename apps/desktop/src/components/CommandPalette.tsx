import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Icon, type IconName } from "./Icon";
import { useModalFocus } from "../useModalFocus";
import { handleImeEnterKeyDown, imeCompositionEnded, imeCompositionInterrupted, imeCompositionStarted, imeConfirmationTaskEnded, imeEnterKeyUp, type ImeEnterState } from "../imeEnter";

export interface PaletteCommand {
  label: string;
  icon: IconName;
  meta: string;
  action: () => void;
  /** Keyboard shortcut hint shown beside the command, already platform-formatted. */
  shortcut?: string;
  /** Extra search terms (synonyms, English names in localized UIs). */
  keywords?: string;
  disabled?: boolean;
}

export interface CommandPaletteProps {
  commands: PaletteCommand[];
  title: string;
  searchPlaceholder: string;
  emptyMessage: string;
  clearLabel: string;
  escapeLabel: string;
  onClose: () => void;
  onCommand?: () => void;
}

/** Searchable keyboard command menu with listbox navigation. */
export function CommandPalette({
  commands,
  title,
  searchPlaceholder,
  emptyMessage,
  clearLabel,
  escapeLabel,
  onClose,
  onCommand,
}: CommandPaletteProps) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  const enterState = useRef<ImeEnterState>("idle");
  const confirmationTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(confirmationTimer.current), []);
  const id = useId();
  const { dialogRef, onKeyDown } = useModalFocus({ onEscape: onClose, initialFocusRef: inputRef });
  const filteredCommands = useMemo(() => {
    // Every whitespace-separated term must match somewhere in the label or
    // keywords, so "add midi" and "midi track" both find "Add MIDI track".
    const terms = query.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean);
    if (terms.length === 0) return commands;
    return commands.filter((command) => {
      const haystack = `${command.label} ${command.keywords ?? ""}`.toLocaleLowerCase();
      return terms.every((term) => haystack.includes(term));
    });
  }, [commands, query]);
  const selectedIndex = filteredCommands.length ? Math.min(activeIndex, filteredCommands.length - 1) : -1;

  useEffect(() => {
    if (selectedIndex < 0) return;
    document.getElementById(`${id}-option-${selectedIndex}`)?.scrollIntoView?.({ block: "nearest" });
  }, [id, selectedIndex]);

  const runCommand = (index: number) => {
    const command = filteredCommands[index];
    if (!command || command.disabled) return;
    command.action();
    onCommand?.();
    onClose();
  };

  const handleInputKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    const isComposing = composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229;
    // Candidate navigation/selection does not end composition. Only an explicit
    // cancellation disarms the following Safari compositionend-before-Enter guard.
    if (composing.current && event.key === "Escape") {
      enterState.current = imeCompositionInterrupted(enterState.current);
    }
    // Palette Enter has no Shift variant: both forms must respect IME confirmation.
    const result = handleImeEnterKeyDown(enterState.current, event.key, false, isComposing, event.nativeEvent.keyCode);
    enterState.current = result.state;
    // Do not preventDefault: candidate navigation/confirmation belongs to the IME.
    if (isComposing || result.suppress) return;
    if (!filteredCommands.length) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((index) => (index + 1) % filteredCommands.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((index) => (index - 1 + filteredCommands.length) % filteredCommands.length);
    } else if (event.key === "Home") {
      event.preventDefault();
      setActiveIndex(0);
    } else if (event.key === "End") {
      event.preventDefault();
      setActiveIndex(filteredCommands.length - 1);
    } else if (event.key === "Enter") {
      event.preventDefault();
      runCommand(selectedIndex);
    }
  };

  return (
    <div
      className="palette-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
      data-testid="command-palette-backdrop"
    >
      <div
        ref={dialogRef}
        className="command-palette"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        onKeyDown={onKeyDown}
        data-testid="command-palette"
        tabIndex={-1}
      >
        <label htmlFor={`${id}-search`}>
          <Icon name="search" />
          <input
            id={`${id}-search`}
            ref={inputRef}
            type="search"
            role="combobox"
            aria-label={searchPlaceholder}
            aria-autocomplete="list"
            aria-expanded={filteredCommands.length > 0}
            aria-controls={`${id}-listbox`}
            aria-activedescendant={selectedIndex >= 0 ? `${id}-option-${selectedIndex}` : undefined}
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setActiveIndex(0);
            }}
            onKeyDown={handleInputKeyDown}
            onKeyUp={(event) => { enterState.current = imeEnterKeyUp(enterState.current, event.key); }}
            onCompositionStart={() => {
              clearTimeout(confirmationTimer.current);
              composing.current = true;
              enterState.current = imeCompositionStarted();
            }}
            onCompositionEnd={() => {
              composing.current = false;
              enterState.current = document.activeElement === inputRef.current ? imeCompositionEnded(enterState.current) : "idle";
              if (enterState.current === "awaiting-confirm") {
                // Match PartnerComposer's bounded Safari compositionend fallback.
                confirmationTimer.current = setTimeout(() => {
                  enterState.current = imeConfirmationTaskEnded(enterState.current);
                }, 100);
              }
            }}
            onBlur={() => {
              clearTimeout(confirmationTimer.current);
              composing.current = false;
              enterState.current = "idle";
            }}
            onPointerDown={() => { enterState.current = imeCompositionInterrupted(enterState.current); }}
            placeholder={searchPlaceholder}
          />
          {query ? (
            <button type="button" aria-label={clearLabel} onClick={() => { setQuery(""); setActiveIndex(0); inputRef.current?.focus(); }}>
              <Icon name="close" size={14} />
            </button>
          ) : <kbd>{escapeLabel}</kbd>}
        </label>
        <p className="tree-label" id={`${id}-title`}>{title}</p>
        <div id={`${id}-listbox`} role="listbox" aria-labelledby={`${id}-title`}>
          {filteredCommands.map((item, index) => (
              <div
                id={`${id}-option-${index}`}
                key={`${item.label}-${index}`}
                role="option"
                aria-selected={index === selectedIndex}
                aria-disabled={item.disabled || undefined}
                onMouseEnter={() => setActiveIndex(index)}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => runCommand(index)}
              >
                <Icon name={item.icon} />
                <strong>{item.label}</strong>
                <small>{item.meta}</small>
                {item.shortcut && <kbd className="palette-shortcut">{item.shortcut}</kbd>}
              </div>
          ))}
        </div>
        {filteredCommands.length === 0 && <p className="tree-label" role="status">{emptyMessage}</p>}
      </div>
    </div>
  );
}
