import { describe, expect, it } from "vitest";
import React from "react";
import { renderToString } from "react-dom/server";
import {
  addPreviewToCacheBudget,
  estimatePreviewCacheBytes,
  MAX_PARALLEL_PROPOSALS_PER_INTENT,
  MAX_PREVIEW_CACHE_BYTES,
  MAX_PREVIEW_CACHE_ENTRIES,
  PluginHealthIndicator,
  proposalBranchKey,
  selectParallelProposalDrafts,
} from "./App";
import type { ComparePreviewResult, Draft, PluginHealthView } from "./types";

function draftFixture(
  draft_id: string,
  intent_ref: string | undefined,
  created_at_ms: number,
): Draft {
  return {
    draft_id,
    session_id: "session",
    label: `Proposal ${draft_id}`,
    base_revision: 0,
    destructive: false,
    diff: {
      changes: [],
      impact: { affected_entities: 1, destructive_effects: 0 },
    },
    created_at_ms,
    expires_at_ms: created_at_ms + 1_000,
    status: "pending",
    intent_ref,
  };
}

function previewFixture(samples: number): ComparePreviewResult {
  return {
    fidelity: { status: "full" },
    delta: {
      integrated_lufs: null,
      true_peak_dbtp: null,
      band_energy_db: null,
      centroid_hz: null,
    },
    base: {
      fidelity: { status: "full" },
      analysis: { loudness: null, spectrum: null },
      audio: Array.from({ length: samples }, () => 0),
    },
    proposed: {
      fidelity: { status: "full" },
      analysis: { loudness: null, spectrum: null },
      audio: Array.from({ length: samples }, () => 0),
    },
  };
}

function previewWithAudioLengths(baseLength: number, proposedLength: number): ComparePreviewResult {
  const preview = previewFixture(0);
  preview.base.audio = { length: baseLength } as unknown as number[];
  preview.proposed.audio = { length: proposedLength } as unknown as number[];
  return preview;
}

describe("PluginHealthIndicator", () => {
  it("renders correctly for available status without clamp", () => {
    const healthEntry: PluginHealthView = {
      instance_id: "test-id",
      status: "available",
      latency_clamped: false,
      raw_latency: 0,
    };
    const html = renderToString(<PluginHealthIndicator healthEntry={healthEntry} />);
    expect(html).toContain("plugin-health available");
    expect(html).not.toContain("clamped");
    expect(html).toContain("Available");
    expect(html).toContain("running");
  });

  it("renders warning and raw latency when latency is clamped", () => {
    const healthEntry: PluginHealthView = {
      instance_id: "test-id",
      status: "available",
      latency_clamped: true,
      raw_latency: 5000,
    };
    const html = renderToString(<PluginHealthIndicator healthEntry={healthEntry} />);
    expect(html).toContain("plugin-health available clamped");
    expect(html).toContain("Available");
    expect(html).toContain("running");
    expect(html).toContain("Warning: 報告 latency 5000 samples / 補償上限 4096 samples");
  });

  it("renders correct detail for other statuses", () => {
    const healthEntry: PluginHealthView = {
      instance_id: "test-id",
      status: "crashed",
      latency_clamped: false,
      raw_latency: 0,
    };
    const html = renderToString(<PluginHealthIndicator healthEntry={healthEntry} />);
    expect(html).toContain("plugin-health crashed");
    expect(html).toContain("Not responding");
    expect(html).toContain("crashed or hung");
  });
});

describe("parallel proposal selection", () => {
  it("keeps multiple pending alternatives for the same intent side by side", () => {
    const drafts = [
      draftFixture("draft-a", "intent-1", 1),
      draftFixture("draft-b", "intent-1", 2),
      draftFixture("draft-c", "intent-2", 3),
    ];

    const selected = selectParallelProposalDrafts(drafts);

    expect(selected.map((draft) => draft.draft_id)).toEqual([
      "draft-a",
      "draft-b",
      "draft-c",
    ]);
    expect(selected.filter((draft) => proposalBranchKey(draft) === "intent-1")).toHaveLength(2);
  });

  it("limits each intent branch to two or three visible alternatives", () => {
    const drafts = [
      draftFixture("draft-a", "intent-1", 1),
      draftFixture("draft-b", "intent-1", 2),
      draftFixture("draft-c", "intent-1", 3),
      draftFixture("draft-d", "intent-1", 4),
    ];

    const selected = selectParallelProposalDrafts(drafts);

    expect(selected.map((draft) => draft.draft_id)).toEqual([
      "draft-a",
      "draft-b",
      "draft-c",
    ]);
    expect(selected).toHaveLength(MAX_PARALLEL_PROPOSALS_PER_INTENT);
  });
});

describe("preview cache budget", () => {
  it("keeps only the three most recent preview alternatives", () => {
    let cache: Record<string, ComparePreviewResult> = {};
    for (const id of ["draft-a", "draft-b", "draft-c", "draft-d"]) {
      cache = addPreviewToCacheBudget(cache, id, previewFixture(2));
    }

    expect(Object.keys(cache)).toEqual(["draft-b", "draft-c", "draft-d"]);
    expect(Object.keys(cache)).toHaveLength(MAX_PREVIEW_CACHE_ENTRIES);
  });

  it("rejects a preview entry that would exceed the 512 MB budget", () => {
    const oversized = previewWithAudioLengths(
      MAX_PREVIEW_CACHE_BYTES / Float64Array.BYTES_PER_ELEMENT,
      1,
    );

    expect(estimatePreviewCacheBytes(oversized)).toBeGreaterThan(MAX_PREVIEW_CACHE_BYTES);
    expect(addPreviewToCacheBudget({}, "draft-huge", oversized)).toEqual({});
  });
});
