// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { builtinInstrumentBrowserEntries, getEffectDisplayName, isEffectRoleKnown, isInstrumentEffect, makeInsertOrReplaceInstrumentCommand } from "./App";
import { builtinInstrumentTitleKey } from "./builtinInstruments";
import { formatMessage } from "./i18n";
import type { EffectInstance, TrackDetail } from "./types";

const families = ["piano", "epiano", "pluck", "strings", "winds", "brass", "mallets"] as const;
const effect = (id: string): EffectInstance => ({ id: "instrument", plugin_id: { backend: "built_in", id }, stable_slot_id: "instrument-slot", params: {}, enabled: true, state_ref: null, latency_samples: 0 });

describe("first-class physical instruments", () => {
  for (const family of families) {
    it(`${family} shares the built-in instrument catalog, localized names and replacement path`, () => {
      const id = `float.${family}`;
      const en = builtinInstrumentBrowserEntries((key, vars) => formatMessage("en", key, vars));
      const ja = builtinInstrumentBrowserEntries((key, vars) => formatMessage("ja", key, vars));
      const entry = ja.find(e => e.plugin.id === `builtin:${id}`)!;
      expect(entry.plugin).toMatchObject({ backend: "builtin", role: "instrument", available: true, enabled: true });
      expect(entry.plugin.name).toMatch(/^Float /);
      expect(entry.plugin.name).not.toBe(en.find(e => e.plugin.id === entry.plugin.id)!.plugin.name);
      expect(entry.description).toMatch(/[\u3040-\u30ff\u4e00-\u9fff]/);
      expect(builtinInstrumentTitleKey(entry.plugin.id)).toBe(`physical.${id}.name`);
      expect(isInstrumentEffect(effect(id))).toBe(true);
      expect(isEffectRoleKnown(effect(id))).toBe(true);
      expect(getEffectDisplayName(effect(id), [], (key, vars) => formatMessage("ja", key, vars))).toBe(entry.plugin.name);
      const track: TrackDetail = { track_id: "track", name: "Music", kind: "midi", effects: [effect(id)], gain_db: 0, pan: 0, mute: false, solo: false, plugin_health: [], automation: [], clips: [] };
      // Replacing a physical instrument follows exactly the same command shape as Sampler.
      const physical = makeInsertOrReplaceInstrumentCommand(track, "builtin:float.synth", "new", "Synth", []);
      const sampler = makeInsertOrReplaceInstrumentCommand({ ...track, effects: [effect("float.sampler")] }, "builtin:float.synth", "new", "Synth", []);
      expect(physical).toEqual(sampler);
    });
  }
  it("has no duplicate built-in instrument IDs or unknown title aliases", () => {
    const entries = builtinInstrumentBrowserEntries((key, vars) => formatMessage("en", key, vars));
    expect(new Set(entries.map(e => e.plugin.id)).size).toBe(10);
    expect(builtinInstrumentTitleKey("float.pianissimo")).toBeUndefined();
  });
});
