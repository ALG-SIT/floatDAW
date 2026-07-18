// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { ProjectStart } from "./ProjectStart";

describe("ProjectStart", () => {
  it("offers purpose-based real actions and supports Escape to blank", async () => {
    const onBlank = vi.fn();
    const container = document.createElement("div");
    const root = createRoot(container);
    await act(async () => root.render(<ProjectStart busy={false} onRecord={() => {}} onBeat={() => {}} onImport={() => {}} onMix={() => {}} onAskAI={() => {}} onBlank={onBlank} onGuidedTemplate={() => {}} />));
    expect(container.querySelectorAll(".project-start-grid button")).toHaveLength(6);
    expect(container.querySelector("[role='dialog']")?.getAttribute("aria-modal")).toBe("true");
    await act(async () => container.querySelector<HTMLElement>("[role='dialog']")?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
    expect(onBlank).toHaveBeenCalledOnce();
    await act(async () => root.unmount());
  });
});
