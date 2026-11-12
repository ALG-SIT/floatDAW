// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it } from "vitest";
import { I18nProvider } from "../i18n";
import { PartnerResponse } from "./PartnerResponse";
// @ts-expect-error React test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

it("keeps thinking, tool work and the final Markdown response in one ordered timeline", async () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  try {
    await act(async () => root.render(<I18nProvider><PartnerResponse text="**Finished** without edits." streaming={false} activity={{ requestId: "r", stage: "finished", entries: [
      { kind: "thinking", id: "think", turn: 1, text: "Inspect first", streaming: false },
      { kind: "step", id: "read", stepId: "read", tool: "project_summary", status: "ok" },
    ] }} /></I18nProvider>));
    const items = container.querySelectorAll(".partner-activity-list > li");
    expect(items).toHaveLength(3);
    expect(items[0].classList.contains("partner-activity-thinking")).toBe(true);
    expect(items[1].classList.contains("partner-activity-step")).toBe(true);
    expect(items[2].querySelector("strong")?.textContent).toBe("Finished");
    expect(items[2].classList.contains("is-streaming")).toBe(false);
    // The closing prose is the answer: it starts at the message edge instead of the step rail.
    expect(items[2].classList.contains("is-answer")).toBe(true);
    expect(container.querySelector(".partner-activity-list")?.classList.contains("is-prose-only")).toBe(false);
  } finally { await act(async () => root.unmount()); }
});

it("uses the same Markdown timeline for a streaming ACP-style text-only response", async () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  try {
    await act(async () => root.render(<I18nProvider><PartnerResponse text="**Reading** the project" streaming /></I18nProvider>));
    expect(container.querySelector(".partner-activity-narration.is-streaming strong")?.textContent).toBe("Reading");
    expect(container.querySelector(".partner-activity-list")?.classList.contains("is-prose-only")).toBe(true);
  } finally { await act(async () => root.unmount()); }
});
