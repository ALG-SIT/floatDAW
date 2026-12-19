// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it } from "vitest";
import { I18nProvider } from "../i18n";
import { PartnerResponse } from "./PartnerResponse";
// @ts-expect-error React test environment flag
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

it("leaves only the final Markdown response once thinking and tool work are over", async () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  try {
    await act(async () => root.render(<I18nProvider><PartnerResponse text="**Finished** without edits." streaming={false} activity={{ requestId: "r", stage: "finished", entries: [
      { kind: "thinking", id: "think", turn: 1, text: "Inspect first", streaming: false },
      { kind: "step", id: "read", stepId: "read", tool: "project_summary", status: "ok" },
    ] }} /></I18nProvider>));
    expect(container.querySelector(".partner-activity")?.children).toHaveLength(1);
    expect(container.querySelector(".partner-activity-narration strong")?.textContent).toBe("Finished");
    expect(container.querySelector(".partner-activity-narration")?.classList.contains("is-streaming")).toBe(false);
    expect(container.textContent).toBe("Finished without edits.");
  } finally { await act(async () => root.unmount()); }
});

it("uses the same Markdown response for a streaming ACP-style text-only response", async () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  try {
    await act(async () => root.render(<I18nProvider><PartnerResponse text="**Reading** the project" streaming /></I18nProvider>));
    expect(container.querySelector(".partner-activity-narration.is-streaming strong")?.textContent).toBe("Reading");
    expect(container.querySelector(".partner-activity-live")).toBeNull();
  } finally { await act(async () => root.unmount()); }
});
