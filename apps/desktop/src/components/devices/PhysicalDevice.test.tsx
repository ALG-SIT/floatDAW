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
  { id: "model", name: "Model", unit: "choice", minimum: 0, maximum: 3, default_value: 0, value: 0 },
  { id: "body_size", name: "Body size", unit: "", minimum: 0, maximum: 1, default_value: 0.5, value: 0.5 },
  { id: "release_ms", name: "Release", unit: "ms", minimum: 0, maximum: 100, default_value: 20, value: 20 },
  { id: "new_control", name: "New control", unit: "Hz", minimum: 0, maximum: 100, default_value: 10, value: 10 },
];
let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let state: PluginEditorState;
beforeEach(() => {
  vi.useFakeTimers();
  state = { instance_id: "physical", name: "Pluck", plugin_id: { backend: "built_in", id: "float.pluck" }, enabled: true, revision: 1, sample_rate: 48000, media_slots: [], parameters: parameters() };
  invoke.mockReset();
  invoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
    if (cmd === "get_plugin_editor_state") return state;
    if (cmd === "set_plugin_editor_parameter") {
      state = { ...state, revision: state.revision + 1, parameters: state.parameters.map(p => p.id === args.paramId ? { ...p, value: args.value as number } : p) };
      return state;
    }
    return null;
  });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.useRealTimers(); });
const render = async (language: "en" | "ja" = "en") => { await act(async () => root.render(<I18nProvider initialLanguage={language}><PluginEditorPage instanceId="physical" meterIntervalMs={0} /></I18nProvider>)); };
const calls = (cmd: string) => invoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args);

describe("physical instrument editor", () => {
  it("routes the seven exact built-in IDs only with model metadata", () => {
    for (const id of ["piano", "epiano", "pluck", "strings", "winds", "brass", "mallets"]) {
      expect(resolveBuiltinDevice("builtin", `builtin:float.${id}`, parameters())).not.toBeNull();
      expect(resolveBuiltinDevice("vst3", `float.${id}`, parameters())).toBeNull();
      expect(resolveBuiltinDevice("builtin", `float.${id}`, parameters().slice(1))).toBeNull();
    }
    expect(resolveBuiltinDevice("builtin", "float.unknown", parameters())).toBeNull();
  });
  it("generates localized model options from the reported range and commits selection", async () => {
    state.parameters[0].minimum = 1;
    await render("ja");
    const options = host.querySelectorAll<HTMLButtonElement>("[data-param='model'] [role='radio']");
    expect([...options].map(option => option.textContent)).toEqual(["スチールギター", "エレキベース", "ハープ"]);
    await act(async () => { options[2].click(); await vi.advanceTimersByTimeAsync(40); });
    expect(calls("set_plugin_editor_parameter")).toEqual([{ instanceId: "physical", paramId: "model", value: 3, baseRevision: 1 }]);
  });
  it("groups all reported knobs and previews before a single commit", async () => {
    await render();
    expect(host.querySelector("[aria-label='Tone'] [data-param='body_size']")).not.toBeNull();
    expect(host.querySelector("[aria-label='Envelope'] [data-param='release_ms']")).not.toBeNull();
    expect(host.querySelector("[aria-label='Other'] [data-param='new_control']")?.textContent).toContain("New control");
    const knob = host.querySelector("[data-param='body_size'] input")!;
    await act(async () => { knob.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true })); await vi.advanceTimersByTimeAsync(40); });
    expect(calls("preview_plugin_editor_parameter")).toContainEqual({ instanceId: "physical", paramId: "body_size", value: 0.505 });
    expect(calls("set_plugin_editor_parameter")).toHaveLength(0);
    await act(async () => { knob.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowUp", bubbles: true })); await vi.advanceTimersByTimeAsync(40); });
    expect(calls("set_plugin_editor_parameter")).toEqual([{ instanceId: "physical", paramId: "body_size", value: 0.505, baseRevision: 1 }]);
  });
  it("uses a numbered fallback for model values without a translation", async () => {
    state.parameters[0].maximum = 4;
    await render();
    expect(host.querySelector("[data-param='model']")?.textContent).toContain("Model 4");
  });
});
