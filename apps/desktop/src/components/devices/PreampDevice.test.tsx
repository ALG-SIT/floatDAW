// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../i18n";
import type { PluginEditorState } from "../../types";
import { PluginEditorPage } from "../PluginEditorPage";
import { resolveBuiltinDevice } from "./BuiltinDeviceHost";

// @ts-expect-error React act environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/api/webviewWindow", () => ({ getCurrentWebviewWindow: () => ({ close: vi.fn() }) }));
const parameters = () => [
  { id: "mode", minimum: 0, maximum: 1, value: 0.5 },
  { id: "input_gain_db", minimum: -60, maximum: 24, value: 6 },
  { id: "drive_db", minimum: 0, maximum: 24, value: 9 },
  { id: "output_gain_db", minimum: -60, maximum: 24, value: -3 },
].map(p => ({ ...p, name: p.id, default_value: 0, unit: p.id === "mode" ? "choice" : "dB" }));
let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let state: PluginEditorState;
let rejectCommit: boolean;
beforeEach(() => {
  vi.useFakeTimers();
  rejectCommit = false;
  state = { instance_id: "preamp", name: "Preamp", plugin_id: { backend: "built_in", id: "float.preamp" }, enabled: true, revision: 1, sample_rate: 48000, media_slots: [], parameters: parameters() };
  invoke.mockReset();
  invoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
    if (cmd === "get_plugin_editor_state") return state;
    if (cmd === "set_plugin_editor_parameter") {
      if (rejectCommit) throw new Error("stale revision");
      state = { ...state, revision: state.revision + 1, parameters: state.parameters.map(p => p.id === args.paramId ? { ...p, value: args.value as number } : p) };
      return state;
    }
    return null;
  });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.useRealTimers(); });
const render = async () => { await act(async () => root.render(<I18nProvider initialLanguage="en"><PluginEditorPage instanceId="preamp" meterIntervalMs={0} /></I18nProvider>)); };
const calls = (cmd: string) => invoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args);
const key = async (node: Element, type: string, value: string) => { await act(async () => { node.dispatchEvent(new KeyboardEvent(type, { key: value, bubbles: true })); await vi.advanceTimersByTimeAsync(40); }); };

describe("dedicated preamp on the production editor path", () => {
  it("registers exact built-ins only when all four metadata parameters exist", () => {
    expect(resolveBuiltinDevice("built_in", "builtin:float.preamp", parameters())).not.toBeNull();
    expect(resolveBuiltinDevice("vst3", "float.preamp", parameters())).toBeNull();
    for (const missing of parameters()) expect(resolveBuiltinDevice("builtin", "float.preamp", parameters().filter(p => p.id !== missing.id))).toBeNull();
  });
  it("renders three distinct gain stages, values and a truthful static display via BuiltinDeviceHost", async () => {
    await render();
    expect(host.querySelector("[data-testid='builtin-device'] .device-preamp")).not.toBeNull();
    expect(host.querySelectorAll(".preamp-section")).toHaveLength(3);
    expect(host.querySelectorAll(".device-knob input.knob")).toHaveLength(3);
    expect(host.querySelector(".plugin-editor-param-grid")).toBeNull();
    expect(host.querySelectorAll(".device-frame-meters [role='meter']")).toHaveLength(2);
    expect(host.textContent).toContain("+6.0 dB");
    expect(host.textContent).toContain("-3.0 dB");
    expect(host.querySelector("[role='radio'][aria-checked='true']")?.textContent).toBe("Analog");
  });
  it.each(["mode", "input_gain_db", "output_gain_db", "drive_db"])("uses the generic editor when %s metadata is missing", async id => {
    state.parameters = state.parameters.filter(p => p.id !== id);
    await render();
    expect(host.querySelector("[data-testid='builtin-device']")).toBeNull();
    expect(host.querySelector(".plugin-editor-param-grid")).not.toBeNull();
  });
  it.each([0.49, 0.5, 0.8])("preserves mode threshold and saved value %s until explicitly selected", async mode => {
    state.parameters[0].value = mode;
    await render();
    expect(host.querySelector("[role='radio'][aria-checked='true']")?.textContent).toBe(mode >= 0.5 ? "Analog" : "Clean");
    expect(calls("set_plugin_editor_parameter")).toHaveLength(0);
    const radios = host.querySelectorAll<HTMLButtonElement>(".device-frame-actions [role='radio']");
    await act(async () => { radios[0].click(); await vi.advanceTimersByTimeAsync(40); });
    expect(calls("set_plugin_editor_parameter")).toEqual([{ instanceId: "preamp", paramId: "mode", value: 0, baseRevision: 1 }]);
    expect(state.parameters.find(p => p.id === "drive_db")?.value).toBe(9);
    expect(host.textContent).toContain("Drive is preserved; only applied in Analog mode.");
  });
  it.each(["input_gain_db", "drive_db", "output_gain_db"])("previews %s and commits exactly once on key release", async id => {
    await render();
    const knob = host.querySelector(`.device-knob[data-param='${id}'] input`)!;
    const original = state.parameters.find(p => p.id === id)!.value;
    await key(knob, "keydown", "ArrowUp");
    expect(calls("preview_plugin_editor_parameter")).toContainEqual({ instanceId: "preamp", paramId: id, value: original + 0.1 });
    expect(calls("set_plugin_editor_parameter")).toHaveLength(0);
    await key(knob, "keyup", "ArrowUp");
    expect(calls("set_plugin_editor_parameter")).toEqual([{ instanceId: "preamp", paramId: id, value: original + 0.1, baseRevision: 1 }]);
  });
  it("cancels an audition without committing or losing the saved drive", async () => {
    await render();
    const knob = host.querySelector("[data-param='drive_db'] input")!;
    await key(knob, "keydown", "ArrowUp"); await key(knob, "keydown", "Escape");
    expect(calls("set_plugin_editor_parameter")).toHaveLength(0);
    expect(calls("preview_plugin_editor_parameter").at(-1)).toMatchObject({ paramId: "drive_db", value: 9 });
    expect((knob as HTMLInputElement).value).toBe("9");
  });
  it("rolls back display and audition after a rejected commit, retaining all DSP parameters", async () => {
    await render(); rejectCommit = true;
    const before = structuredClone(state);
    const knob = host.querySelector("[data-param='input_gain_db'] input")!;
    await key(knob, "keydown", "ArrowUp"); await key(knob, "keyup", "ArrowUp");
    expect(host.querySelector(".plugin-editor-error-banner")?.textContent).toContain("stale revision");
    expect((knob as HTMLInputElement).value).toBe("6");
    expect(calls("preview_plugin_editor_parameter").at(-1)).toMatchObject({ paramId: "input_gain_db", value: 6 });
    expect(state).toEqual(before);
  });
});
