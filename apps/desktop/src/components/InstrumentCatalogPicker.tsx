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
}

/** An instrument picker whose open state belongs to one UI surface. */
export function InstrumentCatalogPicker({
  ariaLabel,
  builtinEntries,
  catalog,
  trigger,
  onInsert,
  onOpen,
}: InstrumentCatalogPickerProps) {
  const [open, setOpen] = useState(false);

  return (
    <div className="instrument-add">
      <button type="button" aria-haspopup="dialog" aria-expanded={open} onClick={() => {
        onOpen?.();
        setOpen((wasOpen) => !wasOpen);
      }}>{trigger}</button>
      {open && <PluginCatalogBrowser
        ariaLabel={ariaLabel}
        builtinEntries={builtinEntries}
        catalog={catalog}
        roles={["instrument"]}
        onDismiss={() => setOpen(false)}
        overlay
        onInsert={(plugin) => {
          onInsert(plugin);
          setOpen(false);
        }}
      />}
    </div>
  );
}
