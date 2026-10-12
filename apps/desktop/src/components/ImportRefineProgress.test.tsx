// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../i18n";
import ImportStageList from "./ImportStageList";
import RefineProgress from "./RefineProgress";
import { applyRefineStage, startRefineProgress } from "../refineProgress";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

function render(node: React.ReactNode) {
  act(() => root.render(<I18nProvider>{node}</I18nProvider>));
}

describe("ImportStageList", () => {
  it("keeps finished stages visible and highlights the running one", () => {
    render(<ImportStageList stage="decode" />);
    const items = [...host.querySelectorAll("li")];
    expect(items).toHaveLength(7);
    expect(items[0].className).toContain("is-done");
    expect(items[2].className).toContain("is-current");
    expect(items[3].className).toContain("is-pending");
    expect(host.textContent).not.toContain("write_proxy");
  });
});

describe("RefineProgress", () => {
  it("shows finished and running stages, elapsed seconds, and cancels", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(10_000));
    let progress = startRefineProgress("r1", "d1", 10_000);
    progress = applyRefineStage(progress, "r1", "context_preparation");
    progress = applyRefineStage(progress, "r1", "generation");
    const onCancel = vi.fn();
    render(<RefineProgress progress={progress} onCancel={onCancel} />);
    expect(host.querySelectorAll("li")).toHaveLength(2);
    expect(host.querySelector("li.is-ok")).not.toBeNull();
    expect(host.textContent).not.toContain("context_preparation");
    act(() => { vi.advanceTimersByTime(3000); });
    expect(host.textContent).toMatch(/3/);
    act(() => { host.querySelector("button")!.click(); });
    expect(onCancel).toHaveBeenCalled();
  });
});
