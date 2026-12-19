// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import PartnerActivityTimeline, { stepLabel } from "./PartnerActivityTimeline";
import { I18nProvider } from "../i18n";
import { applyPartnerProgress, emptyActivity, type PartnerProgressPayload } from "../partnerActivity";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLDivElement;
let root: Root;
beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

function build(events: Array<Omit<PartnerProgressPayload, "request_id">>) {
  return events.reduce((state, event) => applyPartnerProgress(state, { request_id: "r", ...event }), emptyActivity("r"));
}
async function render(activity: ReturnType<typeof build>, working = false) {
  await act(async () => { root.render(<I18nProvider><PartnerActivityTimeline activity={activity} working={working} /></I18nProvider>); });
}

describe("PartnerActivityTimeline", () => {
  it("renders nothing before any entry exists", async () => {
    await render(build([{ stage: "routing" }]));
    expect(container.querySelector(".partner-activity")).toBeNull();
  });

  it("shows only the newest running step as one line, and nothing once all work is done", async () => {
    await render(build([
      { stage: "partner_tool:measure_mix", step_id: "a", tool: "measure_mix" },
      { stage: "partner_tool_finished", step_id: "a", tool: "measure_mix", ok: true },
      { stage: "partner_tool:list_sounds", step_id: "b", tool: "list_sounds" },
      { stage: "partner_tool:set_track_mix", step_id: "c", tool: "set_track_mix" },
    ]));
    const lines = container.querySelectorAll(".partner-activity-live");
    expect(lines).toHaveLength(1);
    expect(lines[0].textContent).toBe("Balancing track levels…");
    expect(lines[0].querySelector('[data-icon="loader"]')).not.toBeNull();
    expect(container.textContent).not.toMatch(/set_track_mix|Measur|sound/);
    expect(container.querySelector("time, details, button")).toBeNull();

    await render(build([
      { stage: "partner_tool:measure_mix", step_id: "a", tool: "measure_mix" },
      { stage: "partner_tool_finished", step_id: "a", tool: "measure_mix", ok: true },
      { stage: "partner_tool:list_sounds", step_id: "b", tool: "list_sounds" },
      { stage: "partner_tool_finished", step_id: "b", tool: "list_sounds", ok: false },
      { stage: "partner_tool:set_track_mix", step_id: "c", tool: "set_track_mix" },
      { stage: "partner_tool_finished", step_id: "c", tool: "set_track_mix", ok: true },
    ]));
    expect(container.querySelector(".partner-activity")).toBeNull();
    expect(container.textContent).toBe("");
  });

  it("keeps only the reply text after a run that thought and used tools", async () => {
    await render(build([
      { stage: "partner_stream", turn: 1, kind: "thinking", delta: "reasoning here" },
      { stage: "partner_tool:measure_mix", step_id: "a", tool: "measure_mix" },
      { stage: "partner_tool_finished", step_id: "a", tool: "measure_mix", ok: true },
      { stage: "partner_stream", turn: 1, kind: "text", delta: "All done." },
      { stage: "partner_turn_finished", turn: 1, keep_text: true },
    ]));
    expect(container.textContent).toBe("All done.");
    expect(container.querySelector(".partner-activity-live")).toBeNull();
  });

  it("names live thinking without showing the reasoning text", async () => {
    await render(build([{ stage: "partner_stream", turn: 1, kind: "thinking", delta: "reasoning here" }]));
    expect(container.querySelector(".partner-activity-live")?.textContent).toBe("Thinking…");
    expect(container.textContent).not.toContain("reasoning here");
  });

  it("announces the current step in a polite live region", async () => {
    await render(build([
      { stage: "partner_stream", turn: 1, kind: "text", delta: "Measuring now." },
      { stage: "partner_tool:measure_mix", step_id: "a", tool: "measure_mix" },
    ]));
    const live = container.querySelector("[role=status][aria-live=polite]");
    expect(live?.textContent).toBe("Measuring the mix…");
  });

  it("keeps a generic line between steps of a live request, but not while the reply streams", async () => {
    await render(build([
      { stage: "partner_tool:measure_mix", step_id: "a", tool: "measure_mix" },
      { stage: "partner_tool_finished", step_id: "a", tool: "measure_mix", ok: true },
    ]), true);
    expect(container.querySelectorAll(".partner-activity-live")).toHaveLength(1);
    await render(build([{ stage: "partner_stream", turn: 1, kind: "text", delta: "Writing" }]), true);
    expect(container.querySelector(".partner-activity-live")).toBeNull();
  });
});

describe("stepLabel for tools outside the fixed set", () => {
  const t = (key: string) => key;
  it("names read-only, editing, and tool-discovery calls without exposing the tool name", () => {
    expect(stepLabel("get_track_detail", t as never)).toBe("partner.activityInspectProject");
    expect(stepLabel("load_factory_instrument", t as never)).toBe("partner.activityChooseInstrument");
    expect(stepLabel("get_agent_tool_schema", t as never)).toBe("partner.activityFindTools");
    expect(stepLabel("rename_track", t as never)).toBe("partner.activityPrepareEdit");
    expect(stepLabel("mystery", t as never)).toBe("partner.activityWorking");
  });
});
