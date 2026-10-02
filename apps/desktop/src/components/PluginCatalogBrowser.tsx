import { useMemo, useState } from "react";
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

/** Uses a vendor folder when the scanner path supplies one, otherwise groups by backend. */
export function pluginCatalogGroup(
  plugin: PluginCatalogEntry,
  builtinLabel: string,
): string {
  const backend = backendLabel(plugin.backend, builtinLabel);
  if (plugin.backend === "builtin" || !plugin.bundle_path) return backend;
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
  return `${roleLabel(plugin.role, t)} · ${backendLabel(plugin.backend, t("plugins.backendBuiltin"))}`;
}

/** Searchable device-chain picker: built-ins first, then vendor/backend groups. */
export function PluginCatalogBrowser({
  ariaLabel,
  builtinEntries,
  catalog,
  roles,
  onInsert,
}: PluginCatalogBrowserProps) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const builtinLabel = t("plugins.backendBuiltin");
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
      const group = pluginCatalogGroup(plugin, builtinLabel);
      const entries = groups.get(group) ?? [];
      entries.push(plugin);
      groups.set(group, entries);
    }
    return [...groups.entries()]
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([group, entries]) => [group, entries.sort((left, right) => left.name.localeCompare(right.name))] as const);
  }, [builtinLabel, catalog, query, roles]);
  const hasMatches = filteredBuiltins.length > 0 || groupedExternal.length > 0;

  return (
    <div className="effect-browser plugin-catalog-browser" role="dialog" aria-label={ariaLabel}>
      <input
        className="plugin-browser-search"
        value={query}
        onChange={(event) => setQuery(event.target.value)}
        placeholder={t("plugins.searchPlaceholder")}
        aria-label={t("plugins.searchPlaceholder")}
      />
      {filteredBuiltins.length > 0 && (
        <section className="plugin-browser-group" aria-label={builtinLabel}>
          <h3>{builtinLabel}</h3>
          {filteredBuiltins.map(({ plugin, description }) => (
            <button key={plugin.id} type="button" onClick={() => onInsert(plugin)}>
              <strong>{plugin.name}</strong>
              <small>{description}</small>
            </button>
          ))}
        </section>
      )}
      {groupedExternal.map(([group, plugins]) => (
        <section className="plugin-browser-group" aria-label={group} key={group}>
          <h3>{group}</h3>
          {plugins.map((plugin) => (
            <button
              key={plugin.id}
              type="button"
              disabled={!plugin.available || !plugin.enabled}
              onClick={() => onInsert(plugin)}
            >
              <strong>{plugin.name}</strong>
              <small>{pluginStatus(plugin, t)}</small>
            </button>
          ))}
        </section>
      ))}
      {!hasMatches && <p className="plugin-browser-empty">{t("plugins.noMatch")}</p>}
    </div>
  );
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
