// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../i18n";
import { dependencyClosure, ProductionPanel } from "./ProductionPanel";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));

const session = {
  session_id: "session-1", revision: 1, goal: "Arrange the song", constraints: [], plan: [],
  skill_versions: {}, records: [],
};
const staleBranch = {
  branch_id: "branch-1", revision: 2, session_id: "session-1", base_revision: 6,
  batch: { label: "Chorus edits", commands: [{}] },
  changes: [{ change_id: "change-1", label: "Add bass", depends_on: [], command_indices: [0], references: [], produces: [] }],
};

let container: HTMLDivElement;
let root: Root;
let listedSessions = [session];
let listedBranches = [staleBranch];
let projectOverview = { revision: 7, sample_rate: 48_000, length_samples: 480_000 };

async function renderPanel(onStateChanged?: () => Promise<void>, props: { embedded?: boolean; refreshToken?: number; preferredSessionId?: string } = {}) {
  await act(async () => {
    root.render(<I18nProvider><ProductionPanel revision={7} onStateChanged={onStateChanged} {...props} /></I18nProvider>);
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  mockInvoke.mockReset();
  listedSessions = [session];
  listedBranches = [staleBranch];
  projectOverview = { revision: 7, sample_rate: 48_000, length_samples: 480_000 };
  mockInvoke.mockImplementation((_command: string, args?: { method?: string; params?: Record<string, unknown> }) => {
    if (_command !== "agent_call") return Promise.resolve(undefined);
    switch (args?.method) {
      case "list_production_sessions": return Promise.resolve(listedSessions);
      case "list_production_skills": return Promise.resolve([]);
      case "get_project_overview": return Promise.resolve(projectOverview);
      case "get_production_session": return Promise.resolve(listedSessions.find((item) => item.session_id === args?.params?.session_id) ?? session);
      case "list_work_branches": return Promise.resolve(listedBranches);
      case "get_work_branch": return Promise.resolve(staleBranch);
      default: return Promise.resolve({});
    }
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("ProductionPanel", () => {
  it("expands selected changes to their transitive dependency closure in stable branch order", () => {
    const changes = [
      { change_id: "base", label: "Create instrument", depends_on: [], command_indices: [0], references: [], produces: [] },
      { change_id: "part", label: "Add bass notes", depends_on: ["base"], command_indices: [1], references: [], produces: [] },
      { change_id: "mix", label: "Balance bass", depends_on: ["part"], command_indices: [2], references: [], produces: [] },
      { change_id: "unrelated", label: "Reverb", depends_on: [], command_indices: [3], references: [], produces: [] },
    ];
    expect(dependencyClosure(changes, ["mix"])).toEqual(["base", "part", "mix"]);
  });

  it("blocks rendering and adoption when a branch is based on a stale project revision", async () => {
    await renderPanel();
    const merge = Array.from(container.querySelectorAll("button")).find((button) => button.textContent?.includes("Adopt selected changes"));
    const render = Array.from(container.querySelectorAll("button")).find((button) => button.textContent?.includes("Render selected changes"));
    expect(container.textContent).toContain("This branch is based on revision 6");
    expect(merge?.disabled).toBe(true);
    expect(render?.disabled).toBe(true);
    expect(mockInvoke).not.toHaveBeenCalledWith("agent_call", expect.objectContaining({ method: "merge_work_branch" }));
  });

  it("refreshes shared sessions, the selected session, branches, selected branch, and overview while preserving selection", async () => {
    const onStateChanged = vi.fn().mockResolvedValue(undefined);
    await renderPanel(onStateChanged);
    const refreshedSession = { ...session, revision: 2, goal: "Updated by another agent" };
    const refreshedBranch = { ...staleBranch, revision: 3, batch: { label: "Updated branch", commands: [{}] } };
    listedSessions = [refreshedSession];
    listedBranches = [refreshedBranch];
    projectOverview = { revision: 7, sample_rate: 96_000, length_samples: 960_000 };

    const refresh = Array.from(container.querySelectorAll("button")).find((button) => button.textContent === "Refresh");
    expect(refresh).toBeDefined();
    await act(async () => {
      refresh?.click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(onStateChanged).toHaveBeenCalledTimes(1);
    expect(projectOverview.revision).toBe(7);
    expect(container.textContent).toContain("Updated by another agent");
    expect(container.textContent).toContain("Updated branch · r6");
    expect(container.textContent).toContain("Project sample rate: 96000 Hz");
    expect(mockInvoke).toHaveBeenCalledWith("agent_call", expect.objectContaining({
      method: "get_production_session", params: { session_id: "session-1" },
    }));
    expect(mockInvoke).toHaveBeenCalledWith("agent_call", expect.objectContaining({
      method: "list_work_branches", params: { session_id: "session-1" },
    }));
    expect(mockInvoke).toHaveBeenCalledWith("agent_call", expect.objectContaining({
      method: "get_work_branch", params: { branch_id: "branch-1" },
    }));
  });

  it("selects a session created by the latest Partner run and refreshes metadata in embedded mode", async () => {
    const generatedSession = { ...session, session_id: "session-run", goal: "Latest Partner run" };
    listedSessions = [session, generatedSession];
    await renderPanel(undefined, { embedded: true, refreshToken: 1, preferredSessionId: "session-run" });

    const panel = container.querySelector('[data-testid="production-panel"]');
    const sessionSelect = container.querySelector<HTMLSelectElement>('select[aria-label="Production session"]');
    const skillsDisclosure = container.querySelector<HTMLDetailsElement>(".production-skill-details");
    expect(panel?.classList.contains("is-embedded")).toBe(true);
    expect(sessionSelect?.value).toBe("session-run");
    expect(skillsDisclosure?.open).toBe(false);
    expect(container.textContent).toContain("Latest Partner run");
    expect(container.textContent).toContain("Work branches and selective adoption");
    expect(mockInvoke).toHaveBeenCalledWith("agent_call", expect.objectContaining({
      method: "get_production_session", params: { session_id: "session-run" },
    }));
  });
});
