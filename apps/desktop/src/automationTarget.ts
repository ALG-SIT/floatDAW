import type { AutomationTarget, ParameterMetadata } from "./types";

interface AutomationTargetDetail {
  prefix: string; paramId: string; commandTarget: string;
  minimum: number; maximum: number; metadataIndex: number;
  meta: ParameterMetadata | undefined; labelKey: "track.gain" | "track.panLabel" | undefined;
}

/** Resolve the shared Command target and display domain without guessing plug-in units. */
export function automationTargetDetails(target: AutomationTarget, metadata: ParameterMetadata[]): AutomationTargetDetail {
  if (target.kind === "track_fader" || target.kind === "track_pan") {
    const fader = target.kind === "track_fader";
    return { prefix: `track:${target.track}`, paramId: fader ? "fader" : "pan",
      commandTarget: `track:${target.track}:${fader ? "fader" : "pan"}`,
      minimum: fader ? -60 : -1, maximum: fader ? 6 : 1,
      metadataIndex: -1, meta: undefined, labelKey: fader ? "track.gain" : "track.panLabel" };
  }
  const commandTarget = `${target.instance_id}:${target.param_id}`;
  const metadataIndex = metadata.findIndex(item => item.id === commandTarget);
  const meta = metadataIndex >= 0 ? metadata[metadataIndex] : undefined;
  return { prefix: target.instance_id, paramId: target.param_id, commandTarget,
    minimum: meta?.minimum ?? 0, maximum: meta?.maximum ?? 1,
    metadataIndex, meta, labelKey: undefined };
}
