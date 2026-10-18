import type { ExportConfig } from "./types";
export const EXPORT_FORMATS = ["wav", "flac", "mp3", "m4a", "aac"] as const;
export type ExportFileFormat = typeof EXPORT_FORMATS[number];

/** Uses only the basename extension; periods in directories are preserved. */
export function exportFormatFromPath(path: string): ExportFileFormat | null {
  const basename = path.split(/[\\/]/).at(-1) ?? "";
  const dot = basename.lastIndexOf(".");
  const extension = dot > 0 ? basename.slice(dot + 1).toLowerCase() : "";
  return EXPORT_FORMATS.find(format => format === extension) ?? null;
}

export function withExportExtension(path: string, format: ExportFileFormat): string {
  if (!path) return path;
  const separator = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  const dot = path.lastIndexOf(".");
  return `${dot > separator + 1 ? path.slice(0, dot) : path}.${format}`;
}

/** Keeps the selected encoder's supported PCM settings when switching formats. */
export function normalizeExportOptions(config: ExportConfig, format: ExportFileFormat): ExportConfig {
  return {
    ...config,
    bits_per_sample: format === "flac" && config.bits_per_sample === 32 ? 24 : config.bits_per_sample,
    target_hz: format === "mp3" && config.target_hz > 48000 ? 48000 : config.target_hz,
  };
}
