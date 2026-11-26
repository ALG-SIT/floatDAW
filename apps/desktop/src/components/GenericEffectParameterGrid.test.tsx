// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import GenericEffectParameterGrid from "./GenericEffectParameterGrid";
import type { EffectInstance, ParameterMetadata } from "../types";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

let root: Root | undefined;
let host: HTMLDivElement;

function makeEffect(id: string, values: Record<string, number> = {}): EffectInstance {
  return {
    id,
    plugin_id: { backend: "vst3", id: "vst3:vital" },
    stable_slot_id: `slot-${id}`,
    params: values,
    state_ref: null,
    latency_samples: 0,
    enabled: true,
  };
}

function makeMetadata(effectId: string, count: number): ParameterMetadata[] {
  return Array.from({ length: count }, (_, index) => ({
    id: `${effectId}:vst3:${index}`,
    name: index === count - 1 ? "Rare Late Parameter" : `Parameter ${index + 1}`,
    unit: "normalized",
    minimum: 0,
    maximum: 1,
    default_value: 0.35,
    description: "",
  }));
}

afterEach(async () => {
  if (root) await act(async () => root?.unmount());
  root = undefined;
  document.body.innerHTML = "";
});

it("pages all large plug-in parameters, searches late entries, and resets paging when the effect changes", async () => {
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  const firstEffect = makeEffect("effect-first");
  const firstMetadata = makeMetadata(firstEffect.id, 2983);
  const onCommit = vi.fn();
  const onPreview = vi.fn();
  const render = (effect: EffectInstance, parameterMetadata: ParameterMetadata[]) => (
    <GenericEffectParameterGrid effect={effect} parameterMetadata={parameterMetadata} onCommit={onCommit} onPreview={onPreview} />
  );
  await act(async () => root?.render(render(firstEffect, firstMetadata)));

  expect(host.querySelectorAll(".parameter-knob")).toHaveLength(48);
  const nextPage = () => host.querySelector<HTMLButtonElement>('nav[aria-label="Parameter pages"] button:last-child')!;
  await act(async () => nextPage().click());
  expect(host.querySelector("nav[aria-label='Parameter pages']")?.textContent).toContain("2 / 63");
  expect(host.querySelector("nav")?.classList.contains("generic-parameter-pagination")).toBe(true);

  const search = host.querySelector<HTMLInputElement>('input[aria-label="Search parameters…"]')!;
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    setter?.call(search, "Rare Late");
    search.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(host.querySelectorAll(".parameter-knob")).toHaveLength(1);
  expect(host.textContent).toContain("Rare Late Parameter (0–1)");

  const secondEffect = makeEffect("effect-second");
  await act(async () => root?.render(render(secondEffect, makeMetadata(secondEffect.id, 2983))));
  expect((host.querySelector('input[aria-label="Search parameters…"]') as HTMLInputElement).value).toBe("");
  expect(host.querySelector("nav[aria-label='Parameter pages']")?.textContent).toContain("1 / 63");
  expect(host.querySelectorAll(".parameter-knob")).toHaveLength(48);
});

it("resets a parameter to its declared default using the parameter's unit step", async () => {
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  const effect = makeEffect("effect-reset", { "vst3:0": 0.8 });
  const onCommit = vi.fn();
  await act(async () => root?.render(
    <GenericEffectParameterGrid
      effect={effect}
      parameterMetadata={makeMetadata(effect.id, 1)}
      onCommit={onCommit}
      onPreview={vi.fn()}
    />,
  ));
  const slider = host.querySelector<HTMLInputElement>('input[type="range"]')!;
  await act(async () => slider.dispatchEvent(new PointerEvent("pointerdown", { button: 0, altKey: true, bubbles: true })));
  expect(onCommit).toHaveBeenCalledWith("vst3:0", 0.35);
});
