import type { DesktopState, EffectInstance, HistoryEntry, PriorHistoryEntry } from "./types";
import type { MessageKey } from "./locales/en";

export type EffectName = (pluginId: EffectInstance["plugin_id"]) => string;
type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;

function taggedValue(value: unknown, tag: string): unknown {
  if (value && typeof value === "object" && "type" in value && value.type === tag && "value" in value) return value.value;
}

function effectState(value: unknown) {
  const effect = taggedValue(value, "effect");
  if (!effect || typeof effect !== "object" || !("enabled" in effect) || typeof effect.enabled !== "boolean" || !("plugin_id" in effect)) return null;
  const plugin = effect.plugin_id;
  if (!plugin || typeof plugin !== "object" || !("backend" in plugin) || !("id" in plugin) || typeof plugin.id !== "string") return null;
  const { backend, id } = plugin;
  if (backend !== "built_in" && backend !== "clap" && backend !== "vst3" && backend !== "au") return null;
  return { enabled: effect.enabled, pluginId: { backend, id } satisfies EffectInstance["plugin_id"] };
}

/** Present app-generated effect operations from their structured diff, never by replacing words in a label. */
export function historyDisplayLabel(entry: HistoryEntry, tracks: DesktopState["tracks"], effectName: EffectName, t: Translate): string {
  if (entry.actor.type !== "user" || (entry.source !== "ui" && entry.source !== "keyboard")) return entry.label;
  const changes = entry.diff.changes;
  const first = changes[0];
  if (!first || first.operation !== "set" || first.target.type !== "effect" || !first.target.id) return entry.label;
  if (changes.length === 1) {
    const before = effectState(first.before);
    const after = effectState(first.after);
    if (before && after && before.enabled !== after.enabled && before.pluginId.id === after.pluginId.id
      && before.pluginId.backend === after.pluginId.backend) {
      return t(after.enabled ? "history.enableEffect" : "history.bypassEffect", { effect: effectName(after.pluginId) });
    }
  }
  if (changes.every(change => change.target.type === "effect" && change.target.id === first.target.id && change.operation === "set"
    && typeof taggedValue(change.after, "effect_param") === "number")) {
    const effect = tracks.flatMap(track => track.effects).find(effect => effect.id === first.target.id);
    return effect ? t("history.adjustEffect", { effect: effectName(effect.plugin_id) }) : t("history.adjustEffectGeneric");
  }
  return entry.label;
}

/** Prior-session audit rows have command kinds, but no diff or recoverable instance. */
export function priorHistoryDisplayLabel(entry: PriorHistoryEntry, t: Translate): string {
  if (entry.actor !== "user" || !entry.command_kinds.length) return entry.label;
  if (entry.command_kinds.every(kind => kind === "set_effect_param") && entry.label === "Adjust plugin parameters") {
    return t("history.adjustEffectGeneric");
  }
  if (entry.command_kinds.length === 1 && entry.command_kinds[0] === "set_effect_enabled") {
    if (entry.label === "Enable plugin") return t("history.enableEffect", { effect: t("history.effectTarget") });
    if (entry.label === "Bypass plugin") return t("history.bypassEffect", { effect: t("history.effectTarget") });
  }
  return entry.label;
}
