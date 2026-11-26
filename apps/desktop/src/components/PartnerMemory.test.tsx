// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PreferenceCandidateCard from "./PreferenceCandidateCard";
import PartnerMemorySettings from "./PartnerMemorySettings";
import PartnerRunSummary from "./PartnerRunSummary";
import { I18nProvider } from "../i18n";
import { partnerRun, preferenceCandidate, type PreferenceItem } from "../partnerArtifacts";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

const candidate: PreferenceItem = {
  id: "11111111-1111-4111-8111-111111111111",
  text: "ベースは控えめにする",
  scope: { type: "global" },
  evidence: "いつもベースは小さめで",
  run_id: null,
  created_at_ms: 1,
  status: "candidate",
};

let container: HTMLDivElement;
let root: Root;

async function render(node: React.ReactNode, language: "en" | "ja" = "ja") {
  await act(async () => {
    root.render(<I18nProvider initialLanguage={language}>{node}</I18nProvider>);
  });
}

function button(label: string): HTMLButtonElement {
  const found = [...container.querySelectorAll("button")].find((b) => b.textContent === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
}

beforeEach(() => {
  mockInvoke.mockReset();
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe("PreferenceCandidateCard", () => {
  it("shows the text and the user's own words, and approves with one click", async () => {
    mockInvoke.mockResolvedValue([]);
    await render(<PreferenceCandidateCard candidate={candidate} />);
    expect(container.textContent).toContain("ベースは控えめにする");
    expect(container.textContent).toContain("いつもベースは小さめで");
    expect(container.textContent).toContain("すべてのプロジェクト");
    await act(async () => { button("覚える").click(); });
    expect(mockInvoke).toHaveBeenCalledWith("review_partner_memory", { id: candidate.id, approve: true, text: null });
    expect(container.textContent).toContain("覚えました");
  });

  it("sends the edited text when editing before remembering", async () => {
    mockInvoke.mockResolvedValue([]);
    await render(<PreferenceCandidateCard candidate={candidate} />);
    await act(async () => { button("編集して覚える").click(); });
    const area = container.querySelector("textarea") as HTMLTextAreaElement;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setter.call(area, "ベースは常に小さめ");
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => { button("保存して覚える").click(); });
    expect(mockInvoke).toHaveBeenCalledWith("review_partner_memory", { id: candidate.id, approve: true, text: "ベースは常に小さめ" });
  });

  it("forgets the candidate and reports a failure", async () => {
    mockInvoke.mockRejectedValueOnce("boom");
    await render(<PreferenceCandidateCard candidate={candidate} />);
    await act(async () => { button("忘れる").click(); });
    expect(mockInvoke).toHaveBeenCalledWith("review_partner_memory", { id: candidate.id, approve: false, text: null });
    expect(container.querySelector("[role=alert]")?.textContent).toContain("boom");
  });
});

describe("PartnerMemorySettings", () => {
  it("lists remembered items and deletes one", async () => {
    const approved: PreferenceItem = { ...candidate, id: "22222222-2222-4222-8222-222222222222", text: "Reverb short", status: "approved" };
    mockInvoke.mockImplementation(async (name: string) => {
      if (name === "list_partner_memory") return [candidate, approved];
      if (name === "review_partner_memory") return [candidate];
      return undefined;
    });
    await render(<PartnerMemorySettings />);
    expect(container.textContent).toContain("Reverb short");
    expect(container.textContent).toContain("承認済み");
    expect(container.textContent).toContain("候補");
    const rows = container.querySelectorAll("li");
    const forget = rows[1].querySelector("button.danger") as HTMLButtonElement;
    await act(async () => { forget.click(); });
    expect(mockInvoke).toHaveBeenCalledWith("review_partner_memory", { id: approved.id, approve: false, text: null });
    expect(container.querySelectorAll("li").length).toBe(1);
  });

  it("shows an empty state", async () => {
    mockInvoke.mockResolvedValue([]);
    await render(<PartnerMemorySettings />);
    expect(container.textContent).toContain("まだありません");
  });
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

  it("parses the run artifact and the candidate artifact", () => {
    const run = partnerRun(artifacts);
    expect(run?.edits).toHaveLength(1);
    expect(run?.checks.map((c) => c.status)).toEqual(["pass", "fail", "unavailable"]);
    expect(preferenceCandidate(artifacts)).toBeNull();
    expect(preferenceCandidate([{ stage: "preference_candidate", status: "pending_approval", content: candidate }])?.text).toBe(candidate.text);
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
