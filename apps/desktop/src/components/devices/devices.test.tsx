// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../i18n";
import { PluginEditorPage } from "../PluginEditorPage";
import type { PluginEditorMeters, PluginEditorParameter, PluginEditorState } from "../../types";
import { resolveBuiltinDevice } from "./BuiltinDeviceHost";
import { createMergedPreview } from "./useDeviceController";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));
vi.mock("@tauri-apps/api/webviewWindow", () => ({
  getCurrentWebviewWindow: () => ({ close: vi.fn() }),
}));

type Spec = [id: string, min: number, max: number, value: number];
const param = ([id, minimum, maximum, value]: Spec): PluginEditorParameter => ({
  id,
  name: id,
  unit: "",
  minimum,
  maximum,
  default_value: value,
  value,
});

/** Mirrors `float_dsp::drum_synth::DRUM_PADS`: seven controls under each pad's prefix. */
const DRUM_PAD_IDS = ["kick", "snare", "clap", "closed_hat", "open_hat", "low_tom", "mid_tom", "high_tom"] as const;
const DRUM_SPECS: Spec[] = [
  ["gain_db", -60, 12, -6],
  ...DRUM_PAD_IDS.flatMap((pad): Spec[] => [
    [`${pad}_tune`, -24, 24, 0],
    [`${pad}_decay_ms`, 10, 2000, 300],
    [`${pad}_tone`, 0, 1, 0.5],
    [`${pad}_gain_db`, -60, 12, 0],
    [`${pad}_pan`, -1, 1, 0],
    [`${pad}_mute`, 0, 1, 0],
    [`${pad}_solo`, 0, 1, 0],
  ]),
];

/** Mirrors `float_dsp::sampler`: eight globals plus seven controls per zone. */
const SAMPLER_ZONE_IDS = ["zone1", "zone2", "zone3", "zone4", "zone5", "zone6", "zone7", "zone8"] as const;
const SAMPLER_SPECS: Spec[] = [
  ["gain_db", -60, 12, -6],
  ["attack_ms", 0.1, 5000, 1],
  ["decay_ms", 1, 5000, 1000],
  ["sustain", 0, 1, 1],
  ["release_ms", 1, 10000, 80],
  ["filter_cutoff_hz", 20, 20000, 20000],
  ["filter_resonance", 0, 1, 0],
  ["velocity_sensitivity", 0, 1, 0.7],
  ...SAMPLER_ZONE_IDS.flatMap((zone): Spec[] => [
    [`${zone}_root_note`, 0, 127, 60],
    [`${zone}_low_note`, 0, 127, 0],
    [`${zone}_high_note`, 0, 127, 127],
    [`${zone}_tune`, -24, 24, 0],
    [`${zone}_gain_db`, -60, 12, 0],
    [`${zone}_pan`, -1, 1, 0],
    [`${zone}_loop`, 0, 1, 0],
  ]),
];

const CATALOG: Record<string, Spec[]> = {
  "float.sampler": SAMPLER_SPECS,
  "float.drums": DRUM_SPECS,
  "float.eq": [["low_gain_db", -18, 18, 0], ["mid_gain_db", -18, 18, 0], ["mid_frequency_hz", 120, 8000, 1000], ["high_gain_db", -18, 18, 0]],
  "float.comp": [["threshold_db", -60, 0, -18], ["ratio", 1, 20, 4], ["attack_ms", 0.1, 200, 10], ["release_ms", 5, 2000, 100], ["makeup_gain_db", -12, 24, 0]],
  "float.limiter": [["ceiling_db", -24, 0, -1], ["release_ms", 10, 1000, 100], ["lookahead_ms", 1, 10, 5]],
  "float.gate": [["threshold_db", -80, 0, -45], ["attack_ms", 0.1, 100, 2], ["hold_ms", 0, 1000, 50], ["release_ms", 5, 2000, 150]],
  "float.saturator": [["drive_db", 0, 36, 0], ["output_trim_db", -36, 12, 0], ["mix", 0, 1, 1]],
  "float.chorus": [["rate_hz", 0.05, 8, 0.8], ["depth_ms", 0.1, 20, 6], ["voices", 2, 3, 3], ["mix", 0, 1, 0.35]],
  "float.delay": [["time_ms", 1, 2000, 375], ["sync", 0, 1, 0], ["division", 0, 11, 6], ["feedback", 0, 0.95, 0.35], ["ping_pong", 0, 1, 1], ["damping_hz", 500, 20000, 8000], ["mix", 0, 1, 0.3]],
  "float.reverb": [["predelay_ms", 0, 200, 20], ["room_size", 0, 1, 0.65], ["damping", 0, 1, 0.35], ["width", 0, 1, 1], ["mix", 0, 1, 0.25]],
  "float.synth": [["waveform", 0, 3, 2], ["attack_ms", 0.1, 5000, 10], ["decay_ms", 1, 5000, 180], ["sustain", 0, 1, 0.7], ["release_ms", 1, 10000, 350], ["filter_cutoff_hz", 20, 20000, 8000], ["filter_resonance", 0, 1, 0.1], ["filter_env_amount", -1, 1, 0.25], ["velocity_sensitivity", 0, 1, 0.8], ["gain_db", -60, 12, -12]],
};

const stateFor = (plugin: string, revision = 1, mediaSlots: PluginEditorState["media_slots"] = []): PluginEditorState => ({
  instance_id: `inst-${plugin}`,
  name: plugin,
  plugin_id: { backend: "builtin", id: plugin },
  enabled: true,
  revision,
  sample_rate: 48_000,
  media_slots: mediaSlots,
  parameters: CATALOG[plugin].map(param),
});

function pointer(target: Element, type: string, clientX: number, clientY: number) {
  target.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, clientX, clientY, button: 0 }));
}

function sizeSvg(svg: Element) {
  const [, , width, height] = (svg.getAttribute("viewBox") ?? "0 0 100 100").split(" ").map(Number);
  svg.getBoundingClientRect = () => ({ left: 0, top: 0, width, height, right: width, bottom: height, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
}

describe("built-in device editors", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;
  let state: PluginEditorState;
  let meters: PluginEditorMeters | null;
  let frames = 0;

  beforeEach(() => {
    vi.useFakeTimers();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    mockInvoke.mockReset();
    meters = null;
    frames = 0;
    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "get_plugin_editor_state") return state;
      if (cmd === "get_plugin_editor_meters") {
        if (!meters) return null;
        frames += 2048;
        return { ...meters, processed_frames: frames };
      }
      if (cmd === "preview_plugin_editor_parameter") return true;
      if (cmd === "set_plugin_editor_parameter") {
        state = {
          ...state,
          revision: state.revision + 1,
          media_slots: [],
          parameters: state.parameters.map((p) => (p.id === args.paramId ? { ...p, value: args.value as number } : p)),
        };
        return state;
      }
      if (cmd === "set_plugin_editor_parameters") {
        const values = args.parameters as Record<string, number>;
        state = {
          ...state,
          revision: state.revision + 1,
          media_slots: [],
          parameters: state.parameters.map((p) => (p.id in values ? { ...p, value: values[p.id] } : p)),
        };
        return state;
      }
      return null;
    });
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    vi.useRealTimers();
  });

  const render = async (
    plugin: string,
    language: "en" | "ja" = "en",
    mediaSlots: PluginEditorState["media_slots"] = [],
  ) => {
    state = stateFor(plugin, 1, mediaSlots);
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage={language}>
          <PluginEditorPage instanceId={state.instance_id} />
        </I18nProvider>,
      );
    });
  };

  const calls = (cmd: string) => mockInvoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args);

  it("chooses a graphical device only for exact built-ins that report the layout's parameters", () => {
    const eq = CATALOG["float.eq"].map(param);
    expect(resolveBuiltinDevice("builtin", "float.eq", eq)).not.toBeNull();
    expect(resolveBuiltinDevice("builtin", "builtin:float.eq", eq)).not.toBeNull();
    expect(resolveBuiltinDevice("vst3", "float.eq", eq)).toBeNull();
    expect(resolveBuiltinDevice("builtin", "float.eq", eq.slice(1))).toBeNull();
    expect(resolveBuiltinDevice("builtin", "float.unknown", eq)).toBeNull();
    expect(resolveBuiltinDevice("builtin", "float.synth", [])).not.toBeNull();
  });

  it.each(Object.keys(CATALOG))("renders %s as a device with a display and bound knobs", async (plugin) => {
    await render(plugin);
    expect(container.querySelector("[data-testid='builtin-device']")).not.toBeNull();
    expect(container.querySelector(plugin === "float.drums" ? ".drum-level-meter" : ".device-screen svg")).not.toBeNull();
    expect(container.querySelectorAll(".device-knob input.knob").length).toBeGreaterThan(1);
    expect(container.querySelector(".plugin-editor-param-grid")).toBeNull();
  });

  it("plays the pad it selects, with a velocity taken from where it was hit", async () => {
    await render("float.drums");
    expect(container.querySelector("[data-pad-button='kick'][aria-pressed='true']")).not.toBeNull();
    expect(container.querySelector(".device-knob[data-param='kick_decay_ms']")).not.toBeNull();

    const openHat = container.querySelector("[data-pad-button='open_hat']") as HTMLButtonElement;
    openHat.getBoundingClientRect = () =>
      ({ left: 0, top: 100, width: 80, height: 40, right: 80, bottom: 140, x: 0, y: 100, toJSON: () => ({}) }) as DOMRect;
    await act(async () => {
      // Near the top of the pad: a hard hit.
      pointer(openHat, "pointerdown", 40, 104);
    });
    const hard = calls("trigger_instrument_note") as { note: number; velocity: number }[];
    expect(hard).toHaveLength(1);
    expect(hard[0].note).toBe(46);
    expect(hard[0].velocity).toBeGreaterThan(110);

    // Hitting a pad selects its source without hiding the other strips.
    expect(container.querySelector("[data-pad-button='open_hat'][aria-pressed='true']")).not.toBeNull();
    expect(container.querySelector(".device-knob[data-param='open_hat_decay_ms']")).not.toBeNull();
    expect(container.querySelector(".device-knob[data-param='kick_decay_ms']")).not.toBeNull();

    await act(async () => {
      // Near the bottom of the same pad: a soft one.
      pointer(openHat, "pointerdown", 40, 138);
    });
    const soft = calls("trigger_instrument_note") as { velocity: number }[];
    expect(soft).toHaveLength(2);
    expect(soft[1].velocity).toBeLessThan(soft[0].velocity);
    // Auditioning must never write to the project.
    expect(calls("set_plugin_editor_parameters")).toHaveLength(0);
    expect(calls("set_plugin_editor_parameter")).toHaveLength(0);
  });

  it("shows a pad as synthetic or sampled and offers the matching actions", async () => {
    await render("float.drums");
    expect(container.querySelector("[data-testid='drums-sample-name']")!.textContent).toBe("Synth");
    // A detached editor may not reach an arbitrary file, so it offers no Load.
    const labels = Array.from(container.querySelectorAll(".device-sample-strip button")).map((node) => node.textContent);
    expect(labels).toEqual(["Clear"]);
    expect(container.querySelector(".device-frame-actions button")?.textContent).toBe("Factory kit");
    expect(container.querySelectorAll(".drum-strip:not(.drum-master)")).toHaveLength(8);
    expect(container.querySelectorAll(".drum-fader input[type=range]")).toHaveLength(9);
    expect((container.querySelector(".device-sample-strip button") as HTMLButtonElement).disabled).toBe(true);

  });

  it("names the sample a pad plays and clears it in one command", async () => {
    await render("float.drums", "en", [{ media_id: "m-1", name: "kick" }, null]);
    expect(container.querySelector("[data-testid='drums-sample-name']")!.textContent).toBe("kick");
    const clear = container.querySelector(".device-sample-strip button") as HTMLButtonElement;
    expect(clear.disabled).toBe(false);

    await act(async () => {
      clear.click();
    });
    expect(calls("clear_instrument_sample")).toEqual([{ instanceId: "inst-float.drums", slot: 0 }]);
  });

  it("commits mute and solo independently to the clicked pad", async () => {
    await render("float.drums");
    for (const label of ["Mute Kick", "Solo Snare"]) {
      const button = container.querySelector<HTMLButtonElement>(`[aria-label="${label}"]`)!;
      expect(button.disabled).toBe(false);
      await act(async () => { button.click(); await vi.advanceTimersByTimeAsync(40); });
    }
    const commits = calls("set_plugin_editor_parameter");
    expect(commits).toMatchObject([{ paramId: "kick_mute", value: 1 }, { paramId: "snare_solo", value: 1 }]);
  });

  it("renders localized device labels", async () => {
    await render("float.comp", "ja");
    expect(container.textContent).toContain("スレッショルド");
    expect(container.textContent).toContain("ゲインリダクション");
  });

  it("shows fixed shelf regions and keeps the draggable mid peak at its selected center", async () => {
    await render("float.eq");
    const regionRects = [...container.querySelectorAll<SVGRectElement>(".eq-band-region")];
    const lowEdge = Number(container.querySelectorAll<SVGLineElement>(".eq-split.fixed")[0].getAttribute("x1"));
    const highEdge = Number(container.querySelectorAll<SVGLineElement>(".eq-split.fixed")[1].getAttribute("x1"));
    const midCenter = Number(container.querySelector<SVGLineElement>(".eq-split-handle line")!.getAttribute("x1"));
    expect(regionRects).toHaveLength(3);
    expect(Number(regionRects[0].getAttribute("x")) + Number(regionRects[0].getAttribute("width"))).toBeCloseTo(lowEdge, 5);
    expect(Number(regionRects[1].getAttribute("x"))).toBeCloseTo(lowEdge, 5);
    expect(Number(regionRects[1].getAttribute("x")) + Number(regionRects[1].getAttribute("width"))).toBeCloseTo(highEdge, 5);
    expect(Number(regionRects[2].getAttribute("x"))).toBeCloseTo(highEdge, 5);
    expect(midCenter).not.toBeCloseTo(highEdge, 0);
    expect(container.querySelector(".eq-split-handle")?.getAttribute("aria-valuenow")).toBe("1000");
  });

  it("drags an EQ band: previews while moving and commits one command on release", async () => {
    await render("float.eq");
    const svg = container.querySelector("[data-testid='eq-display']")!;
    sizeSvg(svg);
    await act(async () => {
      pointer(svg, "pointerdown", 60, 150);
      pointer(svg, "pointermove", 60, 110);
      await vi.advanceTimersByTimeAsync(40);
      pointer(svg, "pointermove", 60, 90);
    });
    const node = container.querySelector("[data-band='low']")!;
    expect(Number(node.getAttribute("aria-valuenow"))).toBeGreaterThan(4);
    expect(calls("preview_plugin_editor_parameter").some((args) => (args as { paramId: string }).paramId === "low_gain_db")).toBe(true);
    expect(calls("set_plugin_editor_parameter")).toHaveLength(0);
    await act(async () => {
      pointer(svg, "pointerup", 60, 90);
      await vi.advanceTimersByTimeAsync(40);
    });
    const commits = calls("set_plugin_editor_parameter") as { paramId: string; value: number; baseRevision: number }[];
    expect(commits).toHaveLength(1);
    expect(commits[0]).toMatchObject({ paramId: "low_gain_db", baseRevision: 1 });
    expect(commits[0].value).toBeGreaterThan(4);
    expect(state.parameters.find((p) => p.id === "low_gain_db")!.value).toBe(commits[0].value);
  });

  it("drags the EQ split line sideways to move the mid/high frequency", async () => {
    await render("float.eq");
    const svg = container.querySelector("[data-testid='eq-display']")!;
    sizeSvg(svg);
    const splitX = Number(container.querySelector(".eq-split-handle line")!.getAttribute("x1"));
    await act(async () => {
      pointer(svg, "pointerdown", splitX, 150);
      pointer(svg, "pointermove", splitX + 80, 150);
      pointer(svg, "pointerup", splitX + 80, 150);
      await vi.advanceTimersByTimeAsync(40);
    });
    const commits = calls("set_plugin_editor_parameter") as { paramId: string; value: number }[];
    expect(commits).toHaveLength(1);
    expect(commits[0].paramId).toBe("mid_frequency_hz");
    expect(commits[0].value).toBeGreaterThan(1500);
  });

  it("routes a mid node gesture to gain even when its hit area overlaps the frequency split", async () => {
    await render("float.eq");
    const svg = container.querySelector<SVGSVGElement>("[data-testid='eq-display']")!;
    sizeSvg(svg);
    const node = container.querySelector<SVGGElement>(".eq-node[data-band='mid']")!;
    const splitX = Number(container.querySelector<SVGLineElement>(".eq-split-handle line")!.getAttribute("x1"));
    const centerY = Number(node.querySelector("circle")!.getAttribute("cy"));
    await act(async () => {
      pointer(node, "pointerdown", splitX, centerY);
      pointer(svg, "pointermove", splitX, centerY - 35);
      pointer(svg, "pointerup", splitX, centerY - 35);
      await vi.advanceTimersByTimeAsync(40);
    });
    const commits = calls("set_plugin_editor_parameter") as { paramId: string; value: number }[];
    expect(commits).toHaveLength(1);
    expect(commits[0].paramId).toBe("mid_gain_db");
    expect(commits[0].value).toBeGreaterThan(0);
  });

  it("adjusts a focused EQ band from the keyboard with one commit per key release", async () => {
    await render("float.eq");
    const node = container.querySelector("[data-band='mid']") as SVGGElement;
    await act(async () => {
      node.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
      node.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
      node.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowUp", bubbles: true }));
      await vi.advanceTimersByTimeAsync(40);
    });
    const commits = calls("set_plugin_editor_parameter") as { paramId: string; value: number }[];
    expect(commits).toHaveLength(1);
    expect(commits[0]).toMatchObject({ paramId: "mid_gain_db" });
    expect(commits[0].value).toBeGreaterThan(0);
  });

  it("does not change mid frequency from horizontal keys on the high-gain node", async () => {
    await render("float.eq");
    const node = container.querySelector("[data-band='high']") as SVGGElement;
    await act(async () => {
      node.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
      node.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowLeft", bubbles: true }));
      node.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
      node.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowRight", bubbles: true }));
      await vi.advanceTimersByTimeAsync(40);
    });
    expect(state.parameters.find((parameter) => parameter.id === "mid_frequency_hz")?.value).toBe(1000);
    expect(calls("preview_plugin_editor_parameter").some((args) => (args as { paramId: string }).paramId === "mid_frequency_hz")).toBe(false);
    expect(calls("set_plugin_editor_parameter").some((args) => (args as { paramId: string }).paramId === "mid_frequency_hz")).toBe(false);
  });

  it("restores the committed sound and shows the rollback banner when a gesture is rejected", async () => {
    await render("float.eq");
    const base = mockInvoke.getMockImplementation()!;
    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "set_plugin_editor_parameter") throw new Error("stale revision");
      return base(cmd, args);
    });
    const node = container.querySelector("[data-band='high']") as SVGGElement;
    await act(async () => {
      node.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
      node.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowDown", bubbles: true }));
      await vi.advanceTimersByTimeAsync(100);
    });
    expect(container.querySelector(".plugin-editor-error-banner")?.textContent).toContain("stale revision");
    expect(node.getAttribute("aria-valuenow")).toBe("0");
    const previews = calls("preview_plugin_editor_parameter") as { paramId: string; value: number }[];
    expect(previews.at(-1)).toMatchObject({ paramId: "high_gain_db", value: 0 });
  });

  it("draws the live analyzer for the EQ and hides the idle hint while audio runs", async () => {
    meters = {
      instance_id: "inst-float.eq",
      processed_frames: 0,
      input_peak_db: -12,
      output_peak_db: -9,
      gain_reduction_db: null,
      spectrum: { bin_hz: 23.4375, input_db: new Array(854).fill(-40), output_db: new Array(854).fill(-30) },
    };
    await render("float.eq");
    expect(container.querySelector(".device-screen-idle")).not.toBeNull();
    await act(async () => {
      // The first idle read backs off to 250 ms before live polling resumes.
      await vi.advanceTimersByTimeAsync(700);
    });
    expect(container.querySelector("[data-testid='eq-analyzer-pre']")).not.toBeNull();
    expect(container.querySelector("[data-testid='eq-analyzer-post']")).not.toBeNull();
    expect(container.querySelector(".device-screen-idle")).toBeNull();
    const output = container.querySelector(".device-meter[aria-label='Output']")!;
    expect(Number(output.getAttribute("aria-valuenow"))).toBeGreaterThan(-12);
  });

  it("swings the compressor needle with gain reduction and marks the live input on the curve", async () => {
    meters = {
      instance_id: "inst-float.comp",
      processed_frames: 0,
      input_peak_db: -6,
      output_peak_db: -14,
      gain_reduction_db: 8,
      spectrum: null,
    };
    await render("float.comp");
    await act(async () => {
      // The first idle read backs off to 250 ms before live polling resumes.
      await vi.advanceTimersByTimeAsync(700);
    });
    const needle = container.querySelector(".device-needle[role='meter']")!;
    expect(Number(needle.getAttribute("aria-valuenow"))).toBeCloseTo(8, 0);
    expect(container.querySelector("[data-testid='comp-live-dot']")).not.toBeNull();
  });

  it("sets the compressor ratio by dragging the line above the threshold", async () => {
    await render("float.comp");
    const svg = container.querySelector("[data-testid='comp-display']")!;
    sizeSvg(svg);
    await act(async () => {
      // Above the -18 dB knee and to its right: grab the upper segment.
      pointer(svg, "pointerdown", 250, 100);
      pointer(svg, "pointermove", 250, 40);
      pointer(svg, "pointerup", 250, 40);
      await vi.advanceTimersByTimeAsync(40);
    });
    const commits = calls("set_plugin_editor_parameter") as { paramId: string; value: number }[];
    expect(commits).toHaveLength(1);
    expect(commits[0].paramId).toBe("ratio");
    expect(commits[0].value).toBeLessThan(4);
  });

  it("switches the delay between free time and tempo-synced note lengths", async () => {
    await render("float.delay");
    expect(container.querySelector(".division-grid")).toBeNull();
    expect(container.querySelector(".device-knob[data-param='time_ms']")).not.toBeNull();
    const sync = container.querySelector("button[role='switch'][data-param='sync']") as HTMLButtonElement;
    await act(async () => {
      sync.click();
      await vi.advanceTimersByTimeAsync(40);
    });
    expect(calls("set_plugin_editor_parameter")).toEqual([expect.objectContaining({ paramId: "sync", value: 1 })]);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(container.querySelectorAll(".division-grid button[role='radio']")).toHaveLength(12);
    expect(container.querySelectorAll("[data-testid='delay-tap']").length).toBeGreaterThan(0);
  });

  it("moves the synth decay point as one atomic decay and sustain edit", async () => {
    await render("float.synth");
    const svg = container.querySelector("[data-testid='synth-envelope']")!;
    sizeSvg(svg);
    const handles = container.querySelectorAll("[data-testid='synth-envelope'] .device-handle circle");
    const decay = handles[1];
    const x = Number(decay.getAttribute("cx"));
    const y = Number(decay.getAttribute("cy"));
    await act(async () => {
      pointer(svg, "pointerdown", x, y);
      pointer(svg, "pointermove", x + 20, y + 30);
      pointer(svg, "pointerup", x + 20, y + 30);
      await vi.advanceTimersByTimeAsync(40);
    });
    const commits = calls("set_plugin_editor_parameters") as { parameters: Record<string, number> }[];
    expect(commits).toHaveLength(1);
    expect(Object.keys(commits[0].parameters).sort()).toEqual(["decay_ms", "sustain"]);
    expect(commits[0].parameters.decay_ms).toBeGreaterThan(180);
    expect(commits[0].parameters.sustain).toBeLessThan(0.7);
    expect(calls("set_plugin_editor_parameter")).toHaveLength(0);
  });

  it("merges pending previews per parameter so a restore is never dropped", async () => {
    const sent: Record<string, number>[] = [];
    const preview = createMergedPreview(async (values) => {
      sent.push(values);
    }, 30);
    preview.push({ a: 1 });
    await vi.advanceTimersByTimeAsync(0);
    preview.push({ a: 2 });
    preview.push({ b: 5 });
    preview.push({ a: 0 });
    await preview.flush();
    expect(sent).toEqual([{ a: 1 }, { a: 0, b: 5 }]);
  });
  it("plays a key, releases it, and selects the zone that answered", async () => {
    await render("float.sampler", "en", [{ media_id: "m-1", name: "piano" }]);
    const key = container.querySelector("[data-key='60']") as SVGRectElement;
    key.getBoundingClientRect = () =>
      ({ left: 0, top: 0, width: 14, height: 100, right: 14, bottom: 100, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
    await act(async () => {
      // Near the bottom of the key: pressing deeper plays harder.
      pointer(key, "pointerdown", 7, 90);
    });
    const played = calls("trigger_instrument_note") as { note: number; velocity: number }[];
    expect(played).toHaveLength(1);
    expect(played[0].note).toBe(60);
    expect(played[0].velocity).toBeGreaterThan(100);

    await act(async () => {
      pointer(key, "pointerup", 7, 90);
    });
    // MIDI convention: a zero velocity releases the note, so nothing hangs.
    expect((calls("trigger_instrument_note") as { velocity: number }[])[1].velocity).toBe(0);
    // Auditioning must never write to the project.
    expect(calls("set_plugin_editor_parameters")).toHaveLength(0);
    expect(calls("set_plugin_editor_parameter")).toHaveLength(0);
  });

  it("sets the selected zone's root from a black key without auditioning", async () => {
    await render("float.sampler", "en", [{ media_id: "m-1", name: "piano" }]);
    await act(async () => { container.querySelector<HTMLButtonElement>("[data-zone='zone2']")!.click(); });
    await act(async () => { container.querySelector<HTMLButtonElement>(".sampler-root-mode")!.click(); });
    await act(async () => {
      pointer(container.querySelector("[data-key='61']")!, "pointerdown", 7, 20);
      await vi.advanceTimersByTimeAsync(40);
    });
    expect(calls("trigger_instrument_note")).toHaveLength(0);
    expect(calls("set_plugin_editor_parameter")).toEqual([
      expect.objectContaining({ paramId: "zone2_root_note", value: 61 }),
    ]);
  });

  it("says so plainly when no zone holds a sample", async () => {
    await render("float.sampler");
    // A sampler has no voice of its own, so an empty one must explain itself.
    expect(container.querySelectorAll(".sampler-key-zone")).toHaveLength(0);
    expect(container.querySelector(".sampler-empty")).not.toBeNull();
  });

  it("pages all MIDI notes without committing or leaving a held key sounding", async () => {
    await render("float.sampler", "en", [{ media_id: "m-1", name: "piano" }]);
    const [down, up] = container.querySelectorAll<HTMLButtonElement>(".sampler-octave");
    const notes = new Set<number>();
    await act(async () => { pointer(container.querySelector("[data-key='60']")!, "pointerdown", 7, 20); });
    for (let step = 0; step < 8 && !down.disabled; step++) await act(async () => down.click());
    expect(down.disabled).toBe(true);
    for (let step = 0; step < 8; step++) {
      const keys = container.querySelectorAll("[data-key]");
      expect(keys).toHaveLength(48);
      keys.forEach(key => notes.add(Number(key.getAttribute("data-key"))));
      if (up.disabled) break;
      await act(async () => up.click());
    }
    expect(up.disabled).toBe(true);
    expect(notes.size).toBe(128);
    expect(calls("trigger_instrument_note")[1]).toMatchObject({ note: 60, velocity: 0 });
    expect(calls("set_plugin_editor_parameter")).toHaveLength(0);
  });

  it("sets the top MIDI root from the sample strip in one edit", async () => {
    await render("float.sampler");
    const root = container.querySelector<HTMLSelectElement>(".device-sample-strip select")!;
    expect(root.options.length).toBe(128);
    await act(async () => {
      root.value = "127";
      root.dispatchEvent(new Event("change", { bubbles: true }));
      await vi.advanceTimersByTimeAsync(40);
    });
    expect(calls("set_plugin_editor_parameter")).toEqual([
      expect.objectContaining({ paramId: "zone1_root_note", value: 127 }),
    ]);
  });

  it("tints every key a loaded zone answers", async () => {
    await render("float.sampler", "en", [{ media_id: "m-1", name: "piano" }]);
    expect(container.querySelectorAll(".sampler-key-zone")).toHaveLength(48);
    expect(container.querySelector(".sampler-empty")).toBeNull();
  });

  it("drags a zone's low-key handle and commits one range change", async () => {
    await render("float.sampler", "en", [{ media_id: "m-1", name: "piano" }]);
    const svg = container.querySelector("[data-testid='sampler-range']")!;
    sizeSvg(svg);
    await act(async () => {
      // The low handle starts at the far left, on the lowest drawn key.
      pointer(svg, "pointerdown", 6, 16);
      pointer(svg, "pointermove", 300, 16);
      pointer(svg, "pointerup", 300, 16);
      await vi.advanceTimersByTimeAsync(40);
    });
    const commits = calls("set_plugin_editor_parameter") as { paramId: string; value: number }[];
    expect(commits).toHaveLength(1);
    expect(commits[0].paramId).toBe("zone1_low_note");
    expect(commits[0].value).toBeGreaterThan(40);
  });

  it("names the sample a zone plays and clears it in one command", async () => {
    await render("float.sampler", "en", [{ media_id: "m-1", name: "piano" }]);
    expect(container.querySelector("[data-testid='sampler-sample-name']")!.textContent).toBe("piano");
    const buttons = Array.from(container.querySelectorAll(".device-sample-strip button")) as HTMLButtonElement[];
    // A detached editor may not reach an arbitrary file, so it offers no Load.
    expect(buttons.map((node) => node.textContent)).toEqual(["Play", "Clear"]);
    await act(async () => {
      buttons[1].click();
    });
    expect(calls("clear_instrument_sample")).toEqual([{ instanceId: "inst-float.sampler", slot: 0 }]);
  });

  it("selects a zone from its chip and brings up that zone's controls", async () => {
    await render("float.sampler");
    expect(container.querySelector(".device-knob[data-param='zone1_tune']")).not.toBeNull();
    await act(async () => {
      (container.querySelector("[data-zone='zone3']") as HTMLButtonElement).click();
    });
    expect(container.querySelector(".device-knob[data-param='zone3_tune']")).not.toBeNull();
    expect(container.querySelector(".device-knob[data-param='zone1_tune']")).toBeNull();
  });
  it("offers the bundled starter instruments and loads one by name", async () => {
    await render("float.sampler");
    const starters = Array.from(container.querySelectorAll(".sampler-factory button")) as HTMLButtonElement[];
    expect(starters.map((node) => node.dataset.factory)).toEqual([
      "piano", "nylon_guitar", "electric_guitar", "electric_bass", "harp", "clarinet", "xylophone", "drone",
    ]);
    // An empty sampler makes no sound at all, so the row asks to be used.
    expect(container.querySelector(".sampler-factory.inviting")).not.toBeNull();

    await act(async () => {
      starters[1].click();
    });
    expect(calls("load_factory_instrument")).toEqual([
      { instanceId: "inst-float.sampler", instrumentId: "nylon_guitar" },
    ]);
  });

  it("stops inviting once a zone holds a sample", async () => {
    await render("float.sampler", "en", [{ media_id: "m-1", name: "piano" }]);
    expect(container.querySelectorAll(".sampler-factory button")).toHaveLength(8);
    expect(container.querySelector(".sampler-factory.inviting")).toBeNull();
  });
});
