import type { ExportConfig, TransportView } from "./types";
import type { MessageKey } from "./locales/en";

/** Shared admission check for the dialog and its export handler. Never rewrites user input. */
export function exportPreflight(
  config: Pick<ExportConfig, "output_path" | "tail_seconds" | "range_kind">,
  transport?: Pick<TransportView, "loop_start" | "loop_end">,
): MessageKey[] {
  const issues: MessageKey[] = [];
  if (!config.output_path.trim()) issues.push("export.preflightPath");
  if (!Number.isFinite(config.tail_seconds) || config.tail_seconds < 0 || config.tail_seconds > 120) {
    issues.push("export.preflightTail");
  }
  // Exporting a stored loop range does not require loop playback to be enabled.
  if (config.range_kind === "loop" && (!transport || !(transport.loop_end > transport.loop_start))) {
    issues.push("export.preflightLoop");
  }
  return issues;
}
