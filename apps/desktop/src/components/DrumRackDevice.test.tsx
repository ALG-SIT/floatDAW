// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../i18n";
import DrumRackDevice from "./DrumRackDevice";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

function pointer(target: Element, type: string, clientX: number, clientY: number) {
  target.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, clientX, clientY, button: 0 }));
}

function sizePad(pad: Element) {
  pad.getBoundingClientRect = () =>
    ({ left: 0, top: 200, width: 60, height: 40, right: 60, bottom: 240, x: 0, y: 200, toJSON: () => ({}) }) as DOMRect;
}

describe("drum kit in the device chain", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;
  const commits: [string, number][] = [];

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    commits.length = 0;
    mockInvoke.mockReset();
    mockInvoke.mockImplementation(async (command: string) => {
      if (command === "get_plugin_editor_state") {
        return { media_slots: [{ media_id: "m-1", name: "kick" }, null] };
      }
      return true;
    });
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  const render = async () => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage="en">
          <DrumRackDevice
            instanceId="inst-1"
            params={{ gain_db: -6 }}
            revision={3}
            onCommitParam={(id, value) => commits.push([id, value])}
          />
        </I18nProvider>,
      );
    });
  };

  const calls = (command: string) =>
    mockInvoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);

  it("offers every pad as a playing surface without opening the editor", async () => {
    await render();
    const pads = container.querySelectorAll("[data-rack-pad]");
    expect(pads).toHaveLength(8);
    expect(container.querySelector("[data-rack-pad='kick']")!.className).toContain("sampled");
    expect(container.querySelector("[data-rack-pad='snare']")!.className).not.toContain("sampled");
  });

  it("plays a pad at a velocity taken from where it was hit", async () => {
    await render();
    const pad = container.querySelector("[data-rack-pad='snare']")!;
    sizePad(pad);
    await act(async () => {
      pointer(pad, "pointerdown", 30, 204);
    });
    const hard = calls("trigger_instrument_note") as { note: number; velocity: number }[];
    expect(hard).toHaveLength(1);
    expect(hard[0].note).toBe(38);
    expect(hard[0].velocity).toBeGreaterThan(110);

    await act(async () => {
      pointer(pad, "pointerdown", 30, 238);
    });
    const soft = calls("trigger_instrument_note") as { velocity: number }[];
    expect(soft[1].velocity).toBeLessThan(soft[0].velocity);
    // A chain-strip audition is not an edit.
    expect(commits).toEqual([]);
  });

  it("plays from the keyboard so the pads are reachable without a pointer", async () => {
    await render();
    const pad = container.querySelector("[data-rack-pad='clap']") as HTMLButtonElement;
    await act(async () => {
      pad.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(calls("trigger_instrument_note")).toEqual([
      { instanceId: "inst-1", note: 39, velocity: 110 },
    ]);
  });
});
