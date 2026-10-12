import type { MessageKey } from "./locales/en";

const PLUGINS_UNAVAILABLE = "export_plugins_unavailable:";

interface ExportErrorTrack<E extends { id: string }> {
  name: string;
  effects: E[];
}

/**
 * Turns an export error into the message shown under the export dialog.
 * The engine stops an export when plug-ins cannot start and names their
 * instances; they are shown as "Track (Plug-in)".
 */
export function describeExportError<E extends { id: string }>(
  message: string,
  tracks: ExportErrorTrack<E>[],
  nameOf: (effect: E) => string,
  t: (key: MessageKey, vars?: Record<string, string | number>) => string,
): string {
  if (!message.includes(PLUGINS_UNAVAILABLE)) return t("export.error", { message });
  const instances = [...message.matchAll(/\[([0-9a-f-]{36})\]/g)].map((match) => match[1]);
  const plugins = instances.map((instance) => {
    for (const track of tracks) {
      const effect = track.effects.find((candidate) => candidate.id === instance);
      if (effect) return `${track.name} (${nameOf(effect)})`;
    }
    return instance;
  });
  return t("export.pluginsUnavailable", { count: instances.length, plugins: plugins.join(", ") });
}
