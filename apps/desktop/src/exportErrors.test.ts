import { describe, expect, it } from "vitest";
import { describeExportError } from "./exportErrors";
import { ja } from "./locales/ja";
import type { MessageKey } from "./locales/en";

const t = (key: MessageKey, vars: Record<string, string | number> = {}) =>
  Object.entries(vars).reduce((text, [name, value]) => text.replaceAll(`{${name}}`, String(value)), ja[key]);

describe("describeExportError", () => {
  const tracks = [
    { name: "Bass", effects: [{ id: "b06669cf-4115-4624-9747-a2f3dcb6abfc", plugin: "Massive X" }] },
    { name: "Keys", effects: [{ id: "4f1d7f6e-2a8c-4b0e-9d2f-0c1a2b3c4d5e", plugin: "Kontakt 8" }] },
  ];
  const nameOf = (effect: { plugin: string }) => effect.plugin;

  it("names the tracks and plug-ins that stopped the export", () => {
    const message = describeExportError(
      'export_plugins_unavailable: "Bass" [b06669cf-4115-4624-9747-a2f3dcb6abfc], "Keys" [4f1d7f6e-2a8c-4b0e-9d2f-0c1a2b3c4d5e]',
      tracks,
      nameOf,
      t,
    );
    expect(message).toContain("2個");
    expect(message).toContain("Bass (Massive X), Keys (Kontakt 8)");
    expect(message).toContain("再スキャン");
  });

  it("keeps other errors as they are", () => {
    expect(describeExportError("disk full", tracks, nameOf, t)).toBe("エラー: disk full");
  });
});
