// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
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
async function render(activity: ReturnType<typeof build>) {
  await act(async () => { root.render(<I18nProvider><PartnerActivityTimeline activity={activity} /></I18nProvider>); });
}

describe("PartnerActivityTimeline", () => {
  it("renders nothing before any entry exists", async () => {
    await render(build([{ stage: "routing" }]));
    expect(container.querySelector(".partner-activity")).toBeNull();
  });

  it("keeps a finished step as a completed record while the next one runs", async () => {
    await render(build([
      { stage: "partner_tool:measure_mix", step_id: "a", tool: "measure_mix" },
      { stage: "partner_tool_finished", step_id: "a", tool: "measure_mix", ok: true },
      { stage: "partner_tool:set_track_mix", step_id: "b", tool: "set_track_mix" },
    ]));
    const steps = [...container.querySelectorAll<HTMLElement>("[data-status]")];
    expect(steps.map((el) => el.dataset.status)).toEqual(["ok", "running"]);
    expect(steps[0].textContent).toContain("Measured the mix");
    expect(steps[1].textContent).toContain("Balancing track levels");
    expect(container.querySelectorAll('.partner-activity-step.is-running [data-icon="loader"]')).toHaveLength(1);
  });

  it("states a failed step in words", async () => {
    await render(build([
      { stage: "partner_tool:measure_mix", step_id: "a", tool: "measure_mix" },
      { stage: "partner_tool_finished", step_id: "a", tool: "measure_mix", ok: false },
    ]));
    expect(container.textContent).toContain("Could not measure the mix");
  });

  it("shows live thinking expanded, then collapses it and lets the user reopen it", async () => {
    await render(build([{ stage: "partner_stream", turn: 1, kind: "thinking", delta: "reasoning here" }]));
    expect(container.querySelector("[data-testid=partner-thinking]")?.textContent).toBe("reasoning here");
    await render(build([
      { stage: "partner_stream", turn: 1, kind: "thinking", delta: "reasoning here" },
      { stage: "partner_turn_finished", turn: 1, keep_text: true },
    ]));
    expect(container.querySelector("[data-testid=partner-thinking]")).toBeNull();
    const toggle = container.querySelector<HTMLButtonElement>(".partner-activity-thinking-toggle")!;
    expect(toggle.textContent).toContain("Thought it through");
    expect(toggle.querySelector('[data-icon="chevronDown"]')).not.toBeNull();
    expect(toggle.querySelector('[data-icon="arrowRight"]')).toBeNull();
    await act(async () => { toggle.click(); });
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(toggle.querySelector('[data-icon="chevronDown"]')).not.toBeNull();
    expect(container.querySelector("[data-testid=partner-thinking]")?.textContent).toBe("reasoning here");
  });

  it("announces step changes in a polite live region without streamed text", async () => {
    await render(build([
      { stage: "partner_stream", turn: 1, kind: "text", delta: "Measuring now." },
      { stage: "partner_tool:measure_mix", step_id: "a", tool: "measure_mix" },
    ]));
    const live = container.querySelector("[role=status][aria-live=polite]");
    expect(live?.textContent).toBe("Measuring the mix");
    expect(container.querySelector(".partner-activity-list")?.getAttribute("aria-live")).toBeNull();
  });

  it("records verification as a completed step once the run moves on", async () => {
    await render(build([{ stage: "partner_verifying" }, { stage: "partner_settling" }]));
    const text = container.querySelector(".partner-activity-list")?.textContent ?? "";
    expect(text).toContain("Checked the changes");
    expect(text).toContain("Finishing up");
  });
});

describe("stepLabel for tools outside the fixed set", () => {
  const t = (key: string) => key;
  it("names read-only, editing, and tool-discovery calls without exposing the tool name", () => {
    expect(stepLabel("get_track_detail", "ok", t as never)).toBe("partner.activityDoneInspectProject");
    expect(stepLabel("load_factory_instrument", "running", t as never)).toBe("partner.activityChooseInstrument");
    expect(stepLabel("get_agent_tool_schema", "ok", t as never)).toBe("partner.activityDoneFindTools");
    expect(stepLabel("rename_track", "failed", t as never)).toBe("partner.activityFailedPrepareEdit");
    expect(stepLabel("mystery", "ok", t as never)).toBe("partner.activityDoneWorking");
  });
});
it.each([[true,1600],[false,3000]] as const)("auto-folds completed work after its hold (%s)",async(ok,delay)=>{
  vi.useFakeTimers();
  try {
    await render(build([{stage:"partner_tool:measure_mix",step_id:"a",tool:"measure_mix"},{stage:"partner_tool_finished",step_id:"a",ok}]));
    const toggle=container.querySelector<HTMLButtonElement>(".work-heading")!;
    act(()=>vi.advanceTimersByTime(delay-1));
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    act(()=>vi.advanceTimersByTime(1));
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    act(()=>toggle.click());
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
  } finally {vi.useRealTimers();}
});
