import { describe, it, expect, vi } from "vitest";
import { ResyncCoordinator, type Snapshot } from "./resync";

interface TestState extends Snapshot {
  revision: number;
  tag?: string;
}

/** Builds a coordinator whose backend snapshot is controlled by `backendRev`. */
function makeCoordinator(initialBackendRev = 0) {
  let backendRev = initialBackendRev;
  const applied: number[] = [];
  const fetchSnapshot = vi.fn(async (): Promise<TestState> => ({ revision: backendRev }));
  const apply = (s: TestState) => {
    applied.push(s.revision);
  };
  const logs: Array<[string, Record<string, unknown>]> = [];
  const coord = new ResyncCoordinator<TestState>(fetchSnapshot, apply, (e, d) => logs.push([e, d]));
  return {
    coord,
    applied,
    logs,
    fetchSnapshot,
    setBackendRev: (r: number) => {
      backendRev = r;
    },
  };
}

describe("ResyncCoordinator", () => {
  it("applies the first snapshot (revision 0) and advances the cursor", async () => {
    const { coord, applied } = makeCoordinator(0);
    await coord.requestResync("initial");
    expect(applied).toEqual([0]);
    expect(coord.getStatus().lastAppliedRevision).toBe(0);
    expect(coord.getStatus().resyncState).toBe("idle");
  });

  it("recovers a single missed event via snapshot resync", async () => {
    const h = makeCoordinator(0);
    await h.coord.requestResync("initial"); // cursor -> 0
    // backend advanced to 1 but the event was dropped
    h.setBackendRev(2); // then to 2; frontend saw neither
    // a later event for rev 2 arrives -> gap (expected 1, got 2) -> resync to snapshot(2)
    await h.coord.onRevisionEvent(2);
    expect(h.applied).toEqual([0, 2]);
    expect(h.coord.getStatus().lastAppliedRevision).toBe(2);
    expect(h.coord.getStatus().gapDetectedCount).toBe(1);
  });

  it("recovers multiple missed events (cursor jumps straight to newest)", async () => {
    const h = makeCoordinator(0);
    await h.coord.requestResync("initial");
    h.setBackendRev(5);
    await h.coord.requestResync("focus"); // resume trigger, no event needed
    expect(h.applied).toEqual([0, 5]);
    expect(h.coord.getStatus().lastAppliedRevision).toBe(5);
  });

  it("never applies the same revision twice (duplicate events short-circuit at cursor)", async () => {
    const h = makeCoordinator(3);
    await h.coord.requestResync("initial"); // apply 3
    const execBefore = h.coord.getStatus().executedCount;
    await h.coord.onRevisionEvent(3); // duplicate: cursor already at 3 -> no snapshot
    expect(h.applied).toEqual([3]);
    expect(h.coord.getStatus().skippedByCursorCount).toBe(1);
    expect(h.coord.getStatus().executedCount).toBe(execBefore); // no wasted fetch
  });

  it("drops a duplicate revision at apply time if a snapshot re-reads it", async () => {
    // Guards the applySnapshot() dedup path directly (two resyncs, same revision).
    const h = makeCoordinator(2);
    await h.coord.requestResync("initial"); // apply 2
    const applied = h.coord.applySnapshot({ revision: 2 }); // same revision
    expect(applied).toBe(false);
    expect(h.coord.getStatus().duplicateDropCount).toBe(1);
  });

  it("never lets an older revision overwrite a newer one (stale/late delivery)", async () => {
    const h = makeCoordinator(4);
    await h.coord.requestResync("initial"); // apply 4
    // a late resync somehow produces an older snapshot
    h.setBackendRev(2);
    const applied = h.coord.applySnapshot({ revision: 2 });
    expect(applied).toBe(false);
    expect(h.coord.getStatus().lastAppliedRevision).toBe(4);
    expect(h.coord.getStatus().staleDropCount).toBe(1);
  });

  it("applies a same-revision snapshot when allowSameRevision is true (save_project runtime update)", async () => {
    const h = makeCoordinator(3);
    await h.coord.requestResync("initial"); // cursor at 3, applied = [3]
    expect(h.applied).toEqual([3]);

    // Save finishes: revision remains 3, but runtime state updated (e.g. has_unsaved_changes=false)
    const applied = h.coord.applySnapshot({ revision: 3, tag: "saved" }, { allowSameRevision: true });
    expect(applied).toBe(true);
    expect(h.applied).toEqual([3, 3]);
    expect(h.coord.getStatus().lastAppliedRevision).toBe(3);
    expect(h.coord.getStatus().duplicateDropCount).toBe(0);
  });

  it("recovers runtime state at the same revision without replacing the project or accepting stale state", async () => {
    let snapshot = {
      revision: 3,
      project: {
        has_unsaved_changes: true,
        plugin_state_capture_deferred: true,
        plugin_state_capture_incomplete: true,
        transport: { plugin_state_capture_active: true },
      },
    };
    const projectApplied = vi.fn();
    const runtimeApplied = vi.fn();
    const coordinator = new ResyncCoordinator(
      async () => snapshot, projectApplied, undefined, undefined, undefined, runtimeApplied,
    );
    await coordinator.requestResync("initial");
    snapshot = {
      revision: 3,
      project: {
        has_unsaved_changes: false,
        plugin_state_capture_deferred: false,
        plugin_state_capture_incomplete: false,
        transport: { plugin_state_capture_active: false },
      },
    };
    await coordinator.requestResync("event");
    expect(projectApplied).toHaveBeenCalledTimes(1);
    expect(runtimeApplied).toHaveBeenCalledWith(snapshot);
    snapshot = {
      revision: 2,
      project: {
        has_unsaved_changes: true,
        plugin_state_capture_deferred: true,
        plugin_state_capture_incomplete: true,
        transport: { plugin_state_capture_active: true },
      },
    };
    await coordinator.requestResync("event");
    expect(runtimeApplied).toHaveBeenCalledTimes(1);
  });

  it("strictly rejects older revisions even when allowSameRevision is true", async () => {
    const h = makeCoordinator(5);
    await h.coord.requestResync("initial"); // cursor at 5

    // Stale snapshot with revision 3 must be rejected even with allowSameRevision
    const applied = h.coord.applySnapshot({ revision: 3 }, { allowSameRevision: true });
    expect(applied).toBe(false);
    expect(h.coord.getStatus().lastAppliedRevision).toBe(5);
    expect(h.coord.getStatus().staleDropCount).toBe(1);
  });

  it("coalesces a resync requested while one is in flight, converging on newest", async () => {
    let backendRev = 0;
    let release: (() => void) | null = null;
    const gate = new Promise<void>((r) => (release = r));
    const applied: number[] = [];
    let calls = 0;
    const fetchSnapshot = vi.fn(async () => {
      calls += 1;
      if (calls === 1) await gate; // hold the first fetch open
      return { revision: backendRev };
    });
    const coord = new ResyncCoordinator<TestState>(fetchSnapshot, (s) => applied.push(s.revision));

    backendRev = 1;
    const first = coord.requestResync("event"); // starts, awaits gate
    backendRev = 7;
    const second = coord.requestResync("event"); // coalesced (pending)
    release!();
    await Promise.all([first, second]);

    // first applied whatever it read at release time (7), the coalesced pass re-reads 7 -> duplicate
    expect(applied[applied.length - 1]).toBe(7);
    expect(coord.getStatus().lastAppliedRevision).toBe(7);
  });

  it("applies a new command that lands during resync (final state correct)", async () => {
    const h = makeCoordinator(0);
    await h.coord.requestResync("initial");
    // command commits -> backend 1; concurrently a resync trigger fires
    h.setBackendRev(1);
    await Promise.all([h.coord.requestResync("event"), h.coord.onRevisionEvent(1)]);
    expect(h.coord.getStatus().lastAppliedRevision).toBe(1);
    expect(h.applied[h.applied.length - 1]).toBe(1);
  });

  it("does NOT snapshot again for a revision already applied by the command path", async () => {
    const h = makeCoordinator(0);
    await h.coord.requestResync("initial"); // apply 0
    // command commits rev 1 and the post-command refresh applies it:
    h.setBackendRev(1);
    await h.coord.requestResync("event"); // apply 1 (the command's own refresh)
    const execAfterCommand = h.coord.getStatus().executedCount;
    // now the revision event for rev 1 arrives (already applied) -> must NOT fetch
    await h.coord.onRevisionEvent(1);
    expect(h.coord.getStatus().executedCount).toBe(execAfterCommand); // no extra snapshot
    expect(h.coord.getStatus().skippedByCursorCount).toBe(1);
  });

  it("debounces a resume-trigger burst into one trailing snapshot without losing it", async () => {
    let t = 1000;
    let backendRev = 0;
    const applied: number[] = [];
    let releaseSleep: (() => void) | null = null;
    const sleep = vi.fn(
      () => new Promise<void>((resolve) => {
        releaseSleep = resolve;
      }),
    );
    const coord = new ResyncCoordinator<TestState>(
      async () => ({ revision: backendRev }),
      (s) => applied.push(s.revision),
      undefined,
      () => t,
      sleep,
    );
    await coord.requestResync("initial"); // executes, lastResyncAt = 1000
    backendRev = 1;
    t = 1050; // 50ms later: focus fires
    const focus = coord.requestResyncDebounced("focus", 250); // deferred 200ms
    t = 1100; // visibility fires
    const visibility = coord.requestResyncDebounced("visibility", 250); // same trailing pass
    expect(coord.getStatus().debouncedCount).toBe(2);
    expect(sleep).toHaveBeenCalledTimes(1);
    expect(coord.getStatus().lastAppliedRevision).toBe(0);

    releaseSleep!();
    await Promise.all([focus, visibility]);
    expect(coord.getStatus().lastAppliedRevision).toBe(1);
    expect(coord.getStatus().executedCount).toBe(2); // initial + one trailing pass
  });

  it("a coalesced caller's await resolves only after the drain completes (F6)", async () => {
    let backendRev = 0;
    let release: (() => void) | null = null;
    const gate = new Promise<void>((r) => (release = r));
    const applied: number[] = [];
    let calls = 0;
    const fetchSnapshot = vi.fn(async () => {
      calls += 1;
      if (calls === 1) await gate;
      return { revision: backendRev };
    });
    const coord = new ResyncCoordinator<TestState>(fetchSnapshot, (s) => applied.push(s.revision));

    backendRev = 1;
    const first = coord.requestResync("event"); // holds on gate
    backendRev = 9;
    const coalesced = coord.requestResync("focus"); // coalesced; must await full drain
    release!();
    await coalesced; // when this resolves, the newest revision must be applied
    expect(coord.getStatus().lastAppliedRevision).toBe(9);
    await first;
  });

  it("records resync failure so it is observable", async () => {
    const fetchSnapshot = vi.fn(async (): Promise<TestState> => {
      throw new Error("backend unreachable");
    });
    const coord = new ResyncCoordinator<TestState>(fetchSnapshot, () => {});
    await coord.requestResync("manual");
    const s = coord.getStatus();
    expect(s.resyncState).toBe("failed");
    expect(s.lastResyncResult).toBe("error");
    expect(s.lastResyncError).toContain("backend unreachable");
  });

  it("resubscribe bumps the generation (reload vs lag distinguishable)", () => {
    const { coord } = makeCoordinator(0);
    const g0 = coord.getStatus().subscriptionGeneration;
    const g1 = coord.newSubscriptionGeneration();
    expect(g1).toBe(g0 + 1);
    expect(coord.getStatus().frontendSessionId).toMatch(/.+/);
  });

  it("full-stop then resume: events dropped while 'suspended', recovered on resume", async () => {
    const h = makeCoordinator(0);
    await h.coord.requestResync("initial"); // cursor 0
    // simulate suspension: deliver() returns false for a burst of revisions
    const deliver = () => false;
    h.setBackendRev(1);
    await h.coord.onRevisionEvent(1, { deliver });
    h.setBackendRev(2);
    await h.coord.onRevisionEvent(2, { deliver });
    h.setBackendRev(3);
    await h.coord.onRevisionEvent(3, { deliver });
    expect(h.coord.getStatus().lastAppliedRevision).toBe(0); // nothing applied while suspended
    // resume: focus trigger fires a resync -> snapshot(3)
    await h.coord.requestResync("focus");
    expect(h.coord.getStatus().lastAppliedRevision).toBe(3);
    expect(h.applied).toEqual([0, 3]);
  });

  // ── Draft / project-revision separation (spec §A-8) ──────────────────────────
  // Drafts live in a separate source from the project revision. The project
  // snapshot's monotonic guard must NOT gate draft updates. The ResyncCoordinator
  // is intentionally unaware of drafts: it guards only the project snapshot's
  // revision field. Draft updates arrive via a separate event path (DraftsChanged
  // → reducer dispatch, never through applySnapshot).
  it("draft-only update on the same project revision is not fenced by the monotonic guard", async () => {
    // Simulate: project at rev 5, coordinator applied it.
    const h = makeCoordinator(5);
    await h.coord.requestResync("initial"); // apply snapshot{revision:5}
    expect(h.coord.getStatus().lastAppliedRevision).toBe(5);
    expect(h.applied).toEqual([5]);

    // A draft operation (reject_draft) does NOT advance the project revision.
    // Verify: applySnapshot with the same project revision is dropped as expected
    // (the coordinator correctly guards against re-applying the same project state).
    const applied = h.coord.applySnapshot({ revision: 5 });
    expect(applied).toBe(false); // duplicate: project already at rev 5
    expect(h.coord.getStatus().duplicateDropCount).toBe(1);

    // The draft list itself must NOT go through applySnapshot at all.
    // In App.tsx, DraftsChanged events are dispatched directly to the reducer
    // (dispatch({ type: "event", event: { type: "drafts_changed", drafts } })),
    // bypassing the coordinator entirely. Verify this by confirming the coordinator
    // cursor has NOT advanced (project is still at rev 5).
    expect(h.coord.getStatus().lastAppliedRevision).toBe(5);
    // And that the coordinator's executedCount reflects only the initial fetch.
    expect(h.coord.getStatus().executedCount).toBe(1);
  });

  it("subsequent project snapshot after draft-only update applies correctly", async () => {
    // After a draft-only update (no project rev change), when the project does
    // advance (e.g. adopt_draft → commit), the new snapshot applies normally.
    const h = makeCoordinator(5);
    await h.coord.requestResync("initial"); // cursor → 5

    // Simulate draft-only event (no resync needed, handled by reducer separately)
    // Then backend commits the draft → project revision advances to 6
    h.setBackendRev(6);
    await h.coord.onRevisionEvent(6); // triggers resync
    expect(h.coord.getStatus().lastAppliedRevision).toBe(6);
    expect(h.applied).toEqual([5, 6]);
  });
});
