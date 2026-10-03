import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Icon, type IconName } from "./Icon";
import { useModalFocus } from "../useModalFocus";

export interface PaletteCommand {
  label: string;
  icon: IconName;
  meta: string;
  action: () => void;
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
  const id = useId();
  const { dialogRef, onKeyDown } = useModalFocus({ onEscape: onClose, initialFocusRef: inputRef });
  const filteredCommands = useMemo(() => {
    const needle = query.trim().toLocaleLowerCase();
    return needle
      ? commands.filter((command) => command.label.toLocaleLowerCase().includes(needle))
      : commands;
  }, [commands, query]);
  const selectedIndex = filteredCommands.length ? Math.min(activeIndex, filteredCommands.length - 1) : -1;

  useEffect(() => {
    if (selectedIndex < 0) return;
    document.getElementById(`${id}-option-${selectedIndex}`)?.scrollIntoView?.({ block: "nearest" });
  }, [id, selectedIndex]);

  const runCommand = (index: number) => {
    const command = filteredCommands[index];
    if (!command) return;
    command.action();
    onCommand?.();
    onClose();
  };

  const handleInputKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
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
                onMouseEnter={() => setActiveIndex(index)}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => runCommand(index)}
              >
                <Icon name={item.icon} />
                <strong>{item.label}</strong>
                <small>{item.meta}</small>
              </div>
          ))}
        </div>
        {filteredCommands.length === 0 && <p className="tree-label" role="status">{emptyMessage}</p>}
      </div>
    </div>
  );
}
