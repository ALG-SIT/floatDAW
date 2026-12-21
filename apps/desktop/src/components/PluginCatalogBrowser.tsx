import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { pluginVendorGroup, splitPluginVendor } from "../pluginVendor";
import { CatalogCascade, type CatalogChoice } from "./CatalogCascade";
import { useI18n } from "../i18n";
import type { PluginBackendKind, PluginCatalogEntry, PluginRole } from "../types";

export interface BuiltinPluginBrowserEntry {
  plugin: PluginCatalogEntry;
  description: string;
}

interface PluginCatalogBrowserProps {
  ariaLabel: string;
  builtinEntries: BuiltinPluginBrowserEntry[];
  catalog: PluginCatalogEntry[];
  roles: PluginRole[];
  onInsert: (plugin: PluginCatalogEntry) => void;
  onDismiss?: () => void;
  overlay?: boolean;
  replacement?: { name: string; id: string; remove: () => void };
  disabled?: boolean;
}

interface BrowserPluginResultsProps {
  catalog: PluginCatalogEntry[];
  query: string;
  canInsert: (plugin: PluginCatalogEntry) => boolean;
  onInsert: (plugin: PluginCatalogEntry) => void;
}

const GENERIC_PLUGIN_FOLDERS = new Set([
  "audio",
  "common files",
  "components",
  "clap",
  "plug-ins",
  "plugins",
  "program files",
  "vst3",
]);

/** Matches a catalog query against the fields people can recognize in the UI. */
export function filterCatalogPlugins(
  catalog: PluginCatalogEntry[],
  query: string,
  roles?: PluginRole[],
): PluginCatalogEntry[] {
  const normalized = query.trim().toLocaleLowerCase();
  return catalog.filter((plugin) => {
    if (roles && !roles.includes(plugin.role)) return false;
    if (!normalized) return true;
    return [plugin.name, plugin.id, plugin.backend, plugin.role, plugin.bundle_path ?? ""]
      .some((field) => field.toLocaleLowerCase().includes(normalized));
  });
}

function backendLabel(backend: PluginBackendKind, builtinLabel: string): string {
  if (backend === "builtin") return builtinLabel;
  if (backend === "au") return "AU";
  return backend.toUpperCase();
}

/** Format menu heading; ADR-0140 experimental formats carry the label. */
function formatMenuLabel(
  format: PluginBackendKind,
  groups: readonly (readonly [string, PluginCatalogEntry[]])[],
  builtinLabel: string,
  experimentalLabel: string,
  long = false,
): string {
  const label = long && format === "au" ? "Audio Units" : backendLabel(format, builtinLabel);
  const experimental = groups.some(([, entries]) =>
    entries[0].backend === format && entries.some(entry => entry.support === "experimental"));
  return experimental ? `${label} (${experimentalLabel})` : label;
}

/** AU は表示名の「メーカー: 製品」で、他は scanner が渡すベンダーフォルダで分け、無ければ形式ごとにまとめる。 */
export function pluginCatalogGroup(
  plugin: PluginCatalogEntry,
  builtinLabel: string,
  otherLabel = "Other",
): string {
  const backend = backendLabel(plugin.backend, builtinLabel);
  if (plugin.backend === "builtin") return backend;
  if (plugin.backend === "au") return `${pluginVendorGroup(plugin.name, otherLabel)} · ${backend}`;
  if (!plugin.bundle_path) return backend;
  const parts = plugin.bundle_path.split(/[\\/]+/).filter(Boolean);
  const parent = parts.length > 1 ? parts[parts.length - 2] : "";
  if (!parent || GENERIC_PLUGIN_FOLDERS.has(parent.toLocaleLowerCase()) || /^[a-z]:$/i.test(parent)) {
    return backend;
  }
  return `${parent} · ${backend}`;
}

function roleLabel(role: PluginRole, t: ReturnType<typeof useI18n>["t"]): string {
  if (role === "instrument") return t("plugins.roleInstrument");
  if (role === "midi_effect") return t("plugins.roleMidi");
  return t("plugins.roleEffect");
}

function pluginStatus(
  plugin: PluginCatalogEntry,
  t: ReturnType<typeof useI18n>["t"],
): string {
  if (!plugin.available) return plugin.availability_reason || t("plugins.unavailable");
  if (!plugin.enabled) return t("plugins.disabled");
  const status = `${roleLabel(plugin.role, t)} · ${backendLabel(plugin.backend, t("plugins.backendBuiltin"))}`;
  return plugin.support === "experimental" ? `${status} · ${t("plugins.experimental")}` : status;
}

function builtinCategory(plugin: PluginCatalogEntry, t: ReturnType<typeof useI18n>["t"]) {
  switch (plugin.id.replace(/^builtin:/, "")) {
    case "float.eq": case "float.saturator": case "float.preamp": return t("mixer.tone");
    case "float.comp": case "float.limiter": case "float.gate": return t("mixer.dynamics");
    case "float.delay": case "float.reverb": case "float.chorus": return t("mixer.space");
    case "float.piano": case "float.epiano": case "float.synth": return t("mixer.keys");
    case "float.strings": case "float.pluck": case "float.winds": case "float.brass": case "float.mallets": return t("mixer.acoustic");
    default: return roleLabel(plugin.role, t);
  }
}

/** Searchable device-chain picker: built-ins first, then vendor/backend groups. */
export function PluginCatalogBrowser({
  ariaLabel,
  builtinEntries,
  catalog,
  roles,
  onInsert,
  onDismiss,
  overlay = false,
  replacement,
  disabled = false,
}: PluginCatalogBrowserProps) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const builtinLabel = t("plugins.backendBuiltin");
  const otherLabel = t("fbIcons.vendorOther");
  const filteredBuiltins = useMemo(() => {
    const normalized = query.trim().toLocaleLowerCase();
    return builtinEntries.filter(({ plugin, description }) =>
      roles.includes(plugin.role)
      && (!normalized || `${plugin.name} ${description}`.toLocaleLowerCase().includes(normalized))
    );
  }, [builtinEntries, query, roles]);
  const groupedExternal = useMemo(() => {
    const groups = new Map<string, PluginCatalogEntry[]>();
    for (const plugin of filterCatalogPlugins(catalog, query, roles)) {
      if (plugin.backend === "builtin") continue;
      const group = pluginCatalogGroup(plugin, builtinLabel, otherLabel);
      const entries = groups.get(group) ?? [];
      entries.push(plugin);
      groups.set(group, entries);
    }
    return [...groups.entries()]
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([group, entries]) => [group, entries.sort((left, right) => left.name.localeCompare(right.name))] as const);
  }, [builtinLabel, catalog, otherLabel, query, roles]);
  const hasMatches = filteredBuiltins.length > 0 || groupedExternal.length > 0;
  const browserRef = useRef<HTMLDivElement>(null);
  const anchorRef = useRef<HTMLSpanElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const onDismissRef = useRef(onDismiss);
  onDismissRef.current = onDismiss;
  const [position, setPosition] = useState({ top: 8, left: 8 });

  useEffect(() => {
    const trigger = anchorRef.current?.parentElement?.querySelector<HTMLButtonElement>(":scope > button");
    const positionPicker = () => {
      if (!trigger) return;
      const rect = trigger.getBoundingClientRect();
      const pickerWidth = Math.min(179, window.innerWidth - 16);
      setPosition({
        top: rect.bottom + 1,
        left: Math.max(8, Math.min(rect.left, window.innerWidth - pickerWidth - 8)),
      });
    };
    if (overlay) positionPicker();
    if (overlay) searchRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      onDismissRef.current?.();
      trigger?.focus();
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)
        || browserRef.current?.contains(target)
        || trigger?.contains(target)) return;
      onDismissRef.current?.();
    };
    const onScroll = (event: Event) => {
      // The catalog is itself scrollable. Only moving its anchor dismisses it.
      if (event.target instanceof Node && browserRef.current?.contains(event.target)) return;
      onDismissRef.current?.();
    };
    const onResize = () => positionPicker();
    const onFocusIn = (event: FocusEvent) => {
      if (event.target instanceof Node && !browserRef.current?.contains(event.target) && !trigger?.contains(event.target)) {
        onDismissRef.current?.();
      }
    };
    if (overlay) {
      document.addEventListener("keydown", onKeyDown);
      document.addEventListener("pointerdown", onPointerDown);
      document.addEventListener("scroll", onScroll, true);
      document.addEventListener("focusin", onFocusIn);
      window.addEventListener("resize", onResize);
    }
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("scroll", onScroll, true);
      document.removeEventListener("focusin", onFocusIn);
      window.removeEventListener("resize", onResize);
    };
  }, [overlay]);

  // Only the backend-qualified catalog id can be selected. The scanner has no
  // per-product channel layouts, so never promise a mono or multi-out variant.
  const product = (plugin: PluginCatalogEntry, description?: string) => {
    const available = plugin.available && plugin.enabled;
    const output = plugin.backend === "builtin" ? t("send.stereo") : t("mixer.defaultOutput");
    const meta = description !== undefined ? description : pluginStatus(plugin, t);
    const button = <button key={plugin.id} type="button" disabled={disabled || !available} onClick={() => onInsert(plugin)}>
      <strong>{plugin.name}</strong>
      {meta && <small>{meta}</small>}
      {available && <small>{output}</small>}
    </button>;
    if (!available || query.trim()) return button;
    return <details key={plugin.id}><summary>{plugin.name}</summary>{button}</details>;
  };
  const categories = new Map<string, BuiltinPluginBrowserEntry[]>();
  for (const entry of filteredBuiltins) {
    const key = builtinCategory(entry.plugin, t);
    const items = categories.get(key) ?? [];
    items.push(entry);
    categories.set(key, items);
  }
  const formats = new Set(groupedExternal.map(([, entries]) => entries[0].backend));
  if (overlay) {
    const items: CatalogChoice[] = [];
    const searching = Boolean(query.trim());
    const choice = (plugin: PluginCatalogEntry, group: string): CatalogChoice => {
      const available = plugin.available && plugin.enabled;
      const checked = replacement?.id === plugin.id;
      // Search results hide the format heading, so the row itself carries the ADR-0140 level.
      const level = plugin.support === "experimental" ? ` (${t("plugins.experimental")})` : "";
      return {
        key: plugin.id, label: searching ? `${plugin.name} · ${group}${level}` : plugin.backend === "au" ? splitPluginVendor(plugin.name).product : plugin.name,
        disabled: disabled || !available, checked,
        title: available ? `${plugin.name}${level}` : `${plugin.name} · ${pluginStatus(plugin, t)}`,
        children: available ? [{ key: plugin.id, checked, disabled,
          label: plugin.backend === "builtin" ? t("send.stereo") : t("mixer.defaultOutput"),
          choose: () => onInsert(plugin) }] : undefined,
      };
    };
    if (replacement && !searching) {
      const current = [...builtinEntries.map(entry => entry.plugin), ...catalog].find(p => p.id === replacement.id);
      items.push(current ? choice(current, "") : { key: "current", label: replacement.name, checked: true, disabled: true });
      items.push({ key: "none", label: t("mixer.none"), separator: true, disabled, choose: replacement.remove });
    }
    const groups = new Map<string, CatalogChoice[]>();
    const labels: Record<string, string> = {
      "float.delay": "Delay", "float.reverb": "Reverb", "float.chorus": "Modulation",
      "float.eq": "EQ", "float.saturator": "Distortion", "float.preamp": "Utility",
      "float.synth": "Synthesizer", "float.sampler": "Sampler", "float.drums": "Drums",
    };
    for (const { plugin } of filteredBuiltins) {
      const label = labels[plugin.id.replace(/^builtin:/, "")] ?? builtinCategory(plugin, t);
      const row = choice(plugin, label);
      if (searching) items.push(row);
      else {
        const list = groups.get(label) ?? [];
        list.push(row);
        groups.set(label, list);
      }
    }
    for (const [label, children] of [...groups].sort(([a], [b]) => a.localeCompare(b))) {
      items.push({ key: label, label, children, separator: Boolean(replacement && items.length === 2) });
    }
    for (const format of formats) {
      const backend = backendLabel(format, builtinLabel);
      const children: CatalogChoice[] = [];
      for (const [group, plugins] of groupedExternal) {
        if (plugins[0].backend !== format) continue;
        const rows = plugins.map(plugin => choice(plugin, backend));
        if (searching) items.push(...rows);
        else if (group === backend) children.push(...rows);
        else children.push({ key: group, label: group.slice(0, -backend.length - 3), children: rows });
      }
      if (!searching) items.push({ key: format,
        label: formatMenuLabel(format, groupedExternal, builtinLabel, t("plugins.experimental"), true),
        separator: items.length > 0 && format === [...formats][0], children });
    }
    return <>
      <span ref={anchorRef} className="plugin-ux-picker-anchor" aria-hidden="true" />
      {createPortal(<div ref={browserRef} className="plugin-catalog-browser plugin-ux-picker" role="dialog" aria-label={ariaLabel}
        style={{ left: position.left }}>
        <CatalogCascade query={query} anchor={position} items={items} empty={t("plugins.noMatch")} search={
          <input ref={searchRef} className="plugin-browser-search" value={query} autoFocus
            title={replacement ? undefined : t(roles.includes("instrument") ? "trackBulk.instrumentFocus" : "trackBulk.effectsSelection")}
            onChange={event => setQuery(event.target.value)} placeholder={t("send.search")}
            aria-label={t("plugins.searchPlaceholder")} autoComplete="off" spellCheck={false} />
        } />
      </div>, document.body)}
    </>;
  }
  const browser = (
    <div ref={browserRef} className={`effect-browser plugin-catalog-browser${overlay ? " plugin-ux-picker" : ""}`} role="dialog" aria-label={ariaLabel} aria-modal="false" style={overlay ? { top: position.top, left: position.left } : undefined}>
      {replacement ? <div className="plugin-browser-group">
        <strong>{replacement.name}</strong>
        <button type="button" disabled={disabled} className="plugin-insert-remove" onClick={replacement.remove}>{t("mixer.none")}</button>
      </div> : <p className="track-bulk-hint">{t(roles.includes("instrument") ? "trackBulk.instrumentFocus" : "trackBulk.effectsSelection")}</p>}
      <input
        ref={searchRef}
        className="plugin-browser-search"
        value={query}
        onChange={(event) => setQuery(event.target.value)}
        placeholder={t("plugins.searchPlaceholder")}
        aria-label={t("plugins.searchPlaceholder")}
        autoComplete="off"
        spellCheck={false}
      />
      {filteredBuiltins.length > 0 && (
        <section className="plugin-browser-group" aria-label={builtinLabel}>
          <h3>{builtinLabel}</h3>
          {[...categories].map(([category, entries]) => <details key={category} open={query.trim() ? true : undefined}>
            <summary>{category}</summary>
            {entries.map(({ plugin, description }) => product(plugin, description))}
          </details>)}
        </section>
      )}
      {[...formats].map(format => <section className="plugin-browser-group" key={format}>
        <details open={query.trim() ? true : undefined}>
          <summary>{formatMenuLabel(format, groupedExternal, builtinLabel, t("plugins.experimental"))}</summary>
          {groupedExternal.filter(([, items]) => items[0].backend === format).map(([group, plugins]) =>
            group === backendLabel(format, builtinLabel) ? plugins.map(plugin => product(plugin)) :
              <details key={group} open={query.trim() ? true : undefined}>
                <summary>{group}</summary>
                {plugins.map(plugin => product(plugin))}
              </details>)}
        </details>
      </section>)}
      {!hasMatches && <p className="plugin-browser-empty">{t("plugins.noMatch")}</p>}
    </div>
  );

  return <>
    <span ref={anchorRef} className="plugin-ux-picker-anchor" aria-hidden="true" />
    {overlay ? createPortal(browser, document.body) : browser}
  </>;
}

/** Plug-in hits shown by the main Browser pane's shared search field. */
export function BrowserPluginResults({
  catalog,
  query,
  canInsert,
  onInsert,
}: BrowserPluginResultsProps) {
  const { t } = useI18n();
  const matches = filterCatalogPlugins(catalog, query);
  if (!query.trim() || matches.length === 0) return null;
  return (
    <>
      <p className="tree-label">{t("browser.tabPlugins")}</p>
      <p className="track-bulk-hint">{t("trackBulk.instrumentFocus")}</p>
      <p className="track-bulk-hint">{t("trackBulk.effectsSelection")}</p>
      {matches.map((plugin) => {
        const insertable = plugin.available && plugin.enabled && canInsert(plugin);
        return (
          <button
            className="tree-item browser-plugin-item"
            type="button"
            key={plugin.id}
            disabled={!insertable}
            onClick={() => onInsert(plugin)}
          >
            <i />
            <span>
              <strong>{plugin.name}</strong>
              <small>{pluginStatus(plugin, t)}</small>
            </span>
            <b>{backendLabel(plugin.backend, t("plugins.backendBuiltin"))}</b>
          </button>
        );
      })}
    </>
  );
}