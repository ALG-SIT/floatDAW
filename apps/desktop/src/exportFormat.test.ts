import { describe, expect, it } from "vitest";
import type { ExportConfig } from "./types";
import { exportFormatFromPath, withExportExtension, normalizeExportOptions } from "./exportFormat";

describe("export file formats", () => {
  it("recognizes supported extensions without treating a directory as an extension", () => {
    expect(exportFormatFromPath("/mix.flac/final")).toBeNull();
    expect(exportFormatFromPath("C:\\mix\\FINAL.MP3")).toBe("mp3");
    expect(exportFormatFromPath("/mix/final.m4a")).toBe("m4a");
    expect(exportFormatFromPath("/mix/final.aac")).toBeNull();
    expect(exportFormatFromPath("final.ogg")).toBeNull();
    expect(exportFormatFromPath("/mix/mp3")).toBeNull();
  });
  it("changes only the file extension and keeps the empty picker value", () => {
    expect(withExportExtension("/mix.v1/final.wav", "flac")).toBe("/mix.v1/final.flac");
    expect(withExportExtension("C:\\mix.v1\\final", "m4a")).toBe("C:\\mix.v1\\final.m4a");
    expect(withExportExtension(".mix", "flac")).toBe(".mix.flac");
    expect(withExportExtension("", "mp3")).toBe("");
  });
});

it("normalizes encoder constraints without altering other export settings", () => {
  const config: ExportConfig = { output_path: "mix.wav", target_hz: 96000, bits_per_sample: 32, range_kind: "loop", is_stem: true, tail_seconds: 2 };
  expect(normalizeExportOptions(config, "flac")).toEqual({ ...config, bits_per_sample: 24 });
  expect(normalizeExportOptions(config, "m4a")).toEqual({ ...config, bits_per_sample: 24 });
  expect(normalizeExportOptions(config, "mp3")).toEqual({ ...config, target_hz: 48000 });
  expect(normalizeExportOptions(config, "wav")).toEqual(config);
});
