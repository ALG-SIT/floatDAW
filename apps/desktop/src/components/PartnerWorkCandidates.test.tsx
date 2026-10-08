// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../i18n";
import { dependencyClosure, PartnerWorkCandidates } from "./PartnerWorkCandidates";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));

type Session = { session_id: string; revision: number; goal: string; constraints: string[]; plan: string[] };
const branch = {
  branch_id: "branch-1", revision: 2, session_id: "session-1", base_revision: 7,
  batch: { label: "Chorus ideas" },
  changes: [
    { change_id: "base", label: "Add pad track", depends_on: [] },
    { change_id: "notes", label: "Write pad chords", depends_on: ["base"] },
    { change_id: "reverb", label: "Add reverb", depends_on: [] },
  ],
};

let container: HTMLDivElement;
let root: Root;
let session: Session;
let branches: typeof branch[];

async function render(revision = 7, onStateChanged?: () => Promise<void>) {
  await act(async () => {
    root.render(<I18nProvider><PartnerWorkCandidates sessionId="session-1" revision={revision} onStateChanged={onStateChanged} /></I18nProvider>);
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  session = { session_id: "session-1", revision: 1, goal: "Make a chorus", constraints: [], plan: [] };
  branches = [branch];
  mockInvoke.mockReset();
  mockInvoke.mockImplementation((command: string, args?: { method?: string; params?: Record<string, unknown> }) => {
    if (command !== "agent_call") return Promise.resolve(undefined);
    switch (args?.method) {
      case "get_production_session": return Promise.resolve(session);
      case "list_work_branches": return Promise.resolve(branches);
      case "get_work_branch": return Promise.resolve(branch);
      case "get_project_overview": return Promise.resolve({ revision: 7, sample_rate: 48_000, length_samples: 48_000 * 60 });
      case "render_work_branch": return Promise.resolve({ preview: { analysis: { loudness: { integrated_lufs: -12.3, true_peak_dbtp: -1.2 } } } });
      default: return Promise.resolve({});
    }
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

const methodCalls = (method: string) => mockInvoke.mock.calls.filter(([, args]) => (args as { method?: string } | undefined)?.method === method);

describe("PartnerWorkCandidates", () => {
  it("expands selected changes to their transitive dependency closure in stable order", () => {
    expect(dependencyClosure(branch.changes, ["notes"])).toEqual(["base", "notes"]);
    expect(dependencyClosure(branch.changes, ["reverb"])).toEqual(["reverb"]);
  });

  it("renders nothing for an ordinary answer without a derived brief or alternatives", async () => {
    branches = [];
    await render();
    expect(container.querySelector("[data-testid=partner-work]")).toBeNull();
  });

  it("shows the goal, conditions and plan the Partner derived, without any input forms", async () => {
    branches = [];
    session = { ...session, constraints: ["130 BPM", "Keep the drums"], plan: ["Write chords", "Balance"] };
    await render();
    const card = container.querySelector("[data-testid=partner-work]");
    expect(card?.textContent).toContain("Make a chorus");
    expect(card?.textContent).toContain("130 BPM");
    expect(card?.textContent).toContain("Write chords");
    expect(card?.querySelector("textarea, input[type=text]")).toBeNull();
  });

  it("keeps required dependencies when a change is deselected and adopts the closure", async () => {
    const onStateChanged = vi.fn(async () => {});
    await render(7, onStateChanged);
    const boxes = [...container.querySelectorAll<HTMLInputElement>("input[type=checkbox]")];
    expect(boxes.map((box) => box.checked)).toEqual([true, true, true]);
    await act(async () => { boxes[2].click(); });
    await act(async () => { boxes[0].click(); });
    // "Write pad chords" still needs "Add pad track", so it stays included.
    expect(container.textContent).toContain("needed by another change");
    const apply = [...container.querySelectorAll("button")].find((button) => button.textContent?.startsWith("Apply"));
    expect(apply?.textContent).toBe("Apply 2 changes");
    await act(async () => { apply?.click(); await new Promise((resolve) => setTimeout(resolve, 0)); });
    expect(methodCalls("merge_work_branch")[0][1]).toMatchObject({ params: { change_ids: ["base", "notes"], expected_revision: 7 } });
    expect(onStateChanged).toHaveBeenCalled();
    expect(container.textContent).toContain("Applied to the project");
  });

  it("explains in plain language when the project changed and hides adopt actions", async () => {
    await render(9);
    expect(container.textContent).toContain("The project has changed");
    expect(container.textContent).not.toMatch(/revision/i);
    expect([...container.querySelectorAll("button")].some((button) => button.textContent?.startsWith("Apply"))).toBe(false);
  });

  it("previews the selected changes and reports loudness in musician terms", async () => {
    await render();
    const check = [...container.querySelectorAll("button")].find((button) => button.textContent === "Check the result");
    await act(async () => { check?.click(); await new Promise((resolve) => setTimeout(resolve, 0)); });
    expect(methodCalls("render_work_branch")[0][1]).toMatchObject({ params: { range: { start_sample: 0, end_sample: 48_000 * 30 } } });
    expect(container.textContent).toContain("-12.3 LUFS");
  });
});
