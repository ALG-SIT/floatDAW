// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { BUILTIN_EFFECT_CATALOG, makeInsertBuiltinEffectCommand } from "./App";
import { LANGUAGE_OPTIONS, dictionaryFor } from "./i18n";
import { metadataForEffect } from "./components/GenericEffectParameterGrid";
import type { EffectInstance, ParameterMetadata } from "./types";

// フロントエンド登録のみ。バックエンドの builtin:float.preamp 実体は core worktree 側の責務。
describe("float.preamp frontend registration", () => {
  it("is in the built-in effect catalog and inserts as builtin:float.preamp", () => {
    expect(BUILTIN_EFFECT_CATALOG).toContainEqual({ id: "float.preamp", key: "preamp" });
    expect(makeInsertBuiltinEffectCommand("t", "float.preamp", "p1", 0).commands[0]).toEqual({
      kind: "insert_effect",
      payload: { track: "t", instance: "p1", plugin_id: "builtin:float.preamp", at: 0 },
    });
  });

  for (const { code } of LANGUAGE_OPTIONS) {
    it(`${code} has a name and description`, () => {
      const dictionary = dictionaryFor(code);
      expect(dictionary["effect.preamp.name"].trim().length).toBeGreaterThan(0);
      expect(dictionary["effect.preamp.description"].trim().length).toBeGreaterThan(0);
    });
  }

  it("generic editor fallback exposes mode 0/1, gain -60..24 and drive 0..24 from backend metadata", () => {
    const effect = {
      id: "pre", plugin_id: { backend: "built_in", id: "float.preamp" }, stable_slot_id: "pre",
      params: { mode: 0, input_gain_db: 0, output_gain_db: 0, drive_db: 0 }, state_ref: null, latency_samples: 0, enabled: true,
    } as EffectInstance;
    const meta = (id: string, minimum: number, maximum: number): ParameterMetadata => ({
      id: `pre:${id}`, name: id, unit: "plain", minimum, maximum, default_value: 0, description: "",
    });
    const views = metadataForEffect(effect, [meta("mode", 0, 1), meta("input_gain_db", -60, 24), meta("output_gain_db", -60, 24), meta("drive_db", 0, 24)]);
    const range = (id: string) => { const v = views.find(x => x.paramId === id)!; return [v.metadata.minimum, v.metadata.maximum]; };
    expect(range("mode")).toEqual([0, 1]);
    expect(range("input_gain_db")).toEqual([-60, 24]);
    expect(range("output_gain_db")).toEqual([-60, 24]);
    expect(range("drive_db")).toEqual([0, 24]);
  });
});

import { createRoot } from "react-dom/client";
import { act } from "react";
import { I18nProvider } from "./i18n";
import GenericEffectParameterGrid, { quantizeChoice } from "./components/GenericEffectParameterGrid";

describe("preamp Mode is a labelled Clean/Analog choice", () => {
  it("quantizes at the half threshold like the DSP (>= 0.5 is Analog)", () => {
    const choices = [{ value: 0 }, { value: 1 }];
    expect([0, 0.2, 0.49, 0.5, 0.51, 1, 7, -3].map(v => quantizeChoice(choices, v))).toEqual([0, 0, 0, 1, 1, 1, 1, 0]);
  });
  it("renders labelled choices, marks a fractional saved value, and commits the backend 0/1", async () => {
    const commits: Array<[string, number]> = [];
    const effect = { id: "pre", plugin_id: { backend: "built_in", id: "float.preamp" }, stable_slot_id: "pre", params: { mode: 0.8, drive_db: 3 }, state_ref: null, latency_samples: 0, enabled: true } as EffectInstance;
    const meta = (id: string, minimum: number, maximum: number): ParameterMetadata => ({ id: `pre:${id}`, name: id === "mode" ? "Mode" : id, unit: "plain", minimum, maximum, default_value: 0, description: "" });
    const host = document.createElement("div"); document.body.append(host); const root = createRoot(host);
    await act(async () => root.render(<I18nProvider initialLanguage="en"><GenericEffectParameterGrid effect={effect} parameterMetadata={[meta("mode", 0, 1), meta("drive_db", 0, 24)]} onCommit={(id, v) => { commits.push([id, v]); }} onPreview={() => undefined} /></I18nProvider>));
    const radios = [...host.querySelectorAll<HTMLElement>('[role="radio"]')];
    expect(radios.map(r => r.textContent)).toEqual(["Clean", "Analog"]);
    expect(radios.map(r => r.getAttribute("aria-checked"))).toEqual(["false", "true"]);
    await act(async () => radios[0].click());
    expect(commits).toEqual([["mode", 0]]);
    expect(host.querySelector('input[type="range"]')).not.toBeNull(); // the other parameters stay sliders
    await act(async () => root.unmount()); host.remove();
  });
});
