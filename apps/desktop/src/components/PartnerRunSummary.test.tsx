// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import PartnerRunSummary from "./PartnerRunSummary";
import { I18nProvider } from "../i18n";
import { partnerRun } from "../partnerArtifacts";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLDivElement;
let root: Root;

async function render(node: React.ReactNode, language: "en" | "ja" = "ja") {
  await act(async () => {
    root.render(<I18nProvider initialLanguage={language}>{node}</I18nProvider>);
  });
}

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("PartnerRunSummary", () => {
  const artifacts = [{
    stage: "partner_run",
    status: "completed",
    content: {
      mode: "direct",
      undo_group: "g",
      edits: [{ tool: "set_track_mix", summary: "Lead -3 dB", revision: 3 }],
      verification: { checks: [
        { name: "loudness", status: "pass", detail: "-14 LUFS" },
        { name: "clipping", status: "fail", detail: "peak +1 dB" },
        { name: "audibility", status: "unavailable", detail: "no render" },
      ] },
    },
  }];

  it("parses the run artifact", () => {
    const run = partnerRun(artifacts);
    expect(run?.edits).toHaveLength(1);
    expect(run?.checks.map((c) => c.status)).toEqual(["pass", "fail", "unavailable"]);
  });

  it("shows the change card and Undo guidance without duplicating verification", async () => {
    await render(<PartnerRunSummary run={partnerRun(artifacts)!} />, "en");
    expect(container.textContent).toContain("One Undo reverts every change");
    expect(container.textContent).toContain("Changes: 1");
    expect(container.textContent).toContain("Lead -3 dB");
    expect(container.textContent).not.toContain("Verification");
    expect(container.querySelector("[data-status]")).toBeNull();
  });

  it("omits the Undo note for a draft", async () => {
    const run = { ...partnerRun(artifacts)!, mode: "draft" as const, undoGroup: null };
    await render(<PartnerRunSummary run={run} />, "en");
    expect(container.textContent).not.toContain("One Undo");
    expect(container.textContent).toContain("nothing was applied");
  });
});
