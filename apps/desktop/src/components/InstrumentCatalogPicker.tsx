import { useState, type ReactNode } from "react";
import { PluginCatalogBrowser, type BuiltinPluginBrowserEntry } from "./PluginCatalogBrowser";
import type { PluginCatalogEntry } from "../types";

interface InstrumentCatalogPickerProps {
  ariaLabel: string;
  builtinEntries: BuiltinPluginBrowserEntry[];
  catalog: PluginCatalogEntry[];
  trigger: ReactNode;
  onInsert: (plugin: PluginCatalogEntry) => void;
  onOpen?: () => void;
  disabled?: boolean;
}

/** An instrument picker whose open state belongs to one UI surface. */
export function InstrumentCatalogPicker({
  ariaLabel,
  builtinEntries,
  catalog,
  trigger,
  onInsert,
  onOpen,
  disabled = false,
}: InstrumentCatalogPickerProps) {
  const [open, setOpen] = useState(false);

  return (
    <div className="instrument-add">
      <button type="button" disabled={disabled} aria-label={ariaLabel} title={ariaLabel} aria-haspopup="dialog" aria-expanded={open} onClick={() => {
        onOpen?.();
        setOpen((wasOpen) => !wasOpen);
      }}>{trigger}</button>
      {open && <PluginCatalogBrowser
        ariaLabel={ariaLabel}
        builtinEntries={builtinEntries}
        catalog={catalog}
        roles={["instrument"]}
        disabled={disabled}
        onDismiss={() => setOpen(false)}
        overlay
        onInsert={(plugin) => {
          if (disabled) return;
          onInsert(plugin);
          setOpen(false);
        }}
      />}
    </div>
  );
}
