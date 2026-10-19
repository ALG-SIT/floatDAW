/**
 * Event-loss → re-sync E2E (deterministic; does NOT depend on OS suspension).
 *
 * Uses the test-only delivery gate (`window.__FLOAT_TEST__`, present only in the
 * `--mode test` frontend build) to drop projection events at the frontend while
 * the backend advances through the real Command path. Then it re-enables
 * delivery and fires a resume trigger, and asserts the frontend reconciles to
 * the authoritative backend revision.
 *
 * The backend Command path and state update are never bypassed: only frontend
 * delivery of `float://event` is gated.
 */
import { copyFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import type { Browser } from "webdriverio";
import { dismissProjectStartModal } from "./startupHelper";

declare const browser: Browser;

const PROJECT = process.env.FLOAT_PROJECT ?? "/tmp/float-e2e-uirun01.floatproj";
const ARTIFACTS = process.env.FLOAT_E2E_ARTIFACTS ?? "/tmp/float-e2e-artifacts";

interface BridgeOverview {
  revision: number;
  tracks: unknown[];
}

function bridgeCall<T>(op: string): Promise<T> {
  const discovery = JSON.parse(
    readFileSync(join(PROJECT, ".floatdaw", "bridge.json"), "utf8"),
  ) as { socket_path: string; token: string };
  return new Promise<T>((resolvePromise, reject) => {
    const socket = connect(discovery.socket_path);
    let buffer = "";
    socket.on("connect", () =>
      socket.write(
        `${JSON.stringify({ token: discovery.token, session_id: randomUUID(), request: { op } })}\n`,
      ),
    );
    socket.on("data", (chunk) => {
      buffer += chunk.toString();
      if (buffer.endsWith("\n")) {
        socket.end();
        try {
          const parsed = JSON.parse(buffer) as { result: T; error: unknown };
          parsed.error ? reject(new Error(JSON.stringify(parsed.error))) : resolvePromise(parsed.result);
        } catch (e) {
          reject(e as Error);
        }
      }
    });
    socket.on("error", reject);
    setTimeout(() => {
      socket.destroy();
      reject(new Error("bridge timeout"));
    }, 10_000);
  });
}

const overview = () => bridgeCall<BridgeOverview>("get_project_overview");
const health = () =>
  browser.execute(() => {
    const h = (window as Window & { __FLOAT_UI_HEALTH__?: { snapshot: () => Record<string, unknown> } })
      .__FLOAT_UI_HEALTH__;
    return h ? h.snapshot() : { missing: true };
  });

async function addTrack(): Promise<void> {
  await dismissProjectStartModal();
  const btn = await browser.$("[data-testid=add-track]");
  await btn.waitForClickable({ timeout: 15_000 });
  await btn.click();
  const choice = await browser.$("[data-testid=add-track-audio-choice]");
  await choice.waitForClickable({ timeout: 15_000 });
  await choice.click();
}

async function domTracks(): Promise<string | null> {
  return browser.execute(
    () => document.querySelector("[data-testid=statusbar-tracks]")?.getAttribute("data-track-count") ?? null,
  );
}

async function domRevision(): Promise<number> {
  return browser.execute(() =>
    Number(document.querySelector("[data-testid=statusbar-tracks]")?.getAttribute("data-revision")),
  );
}

async function waitForConvergence(backend: BridgeOverview, context: string): Promise<void> {
  await browser.waitUntil(async () => Number(await domTracks()) === backend.tracks.length, {
    timeout: 10_000,
    timeoutMsg: `UIRUN-01: frontend did not converge after ${context}`,
  });
  expect(await domRevision()).toBe(backend.revision);
  const h = (await health()) as { sync?: Record<string, number>; unhandledErrors?: unknown[] };
  expect(h.sync?.lastAppliedRevision).toBe(backend.revision);
  expect((h.unhandledErrors ?? []).length).toBe(0);
}

async function waitForDroppedThrough(backend: BridgeOverview, context: string): Promise<void> {
  try {
    await browser.waitUntil(async () => {
      const h = (await health()) as {
        sync?: { lastEmittedRevision?: number; lastAppliedRevision?: number };
      };
      return (
        (h.sync?.lastEmittedRevision ?? -1) >= backend.revision &&
        (h.sync?.lastAppliedRevision ?? -1) < backend.revision
      );
    }, {
      timeout: 10_000,
      timeoutMsg: `event-loss gate did not drop revisions through ${context}`,
    });
  } catch (error) {
    const snapshot = (await health()) as { sync?: Record<string, unknown> };
    throw new Error(
      `event-loss gate did not drop revisions through ${context}; backend=${JSON.stringify(backend)}; ` +
        `frontend=${JSON.stringify(snapshot.sync)}; domRevision=${await domRevision()}; ` +
        `domTracks=${await domTracks()}; cause=${String(error)}`,
    );
  }
  expect(Number(await domTracks())).toBeLessThan(backend.tracks.length);
}

async function saveFailure(name: string): Promise<void> {
  const dir = join(ARTIFACTS, "test-results");
  const safe = name.replace(/[^a-z0-9-]+/gi, "_").slice(0, 80);
  try {
    writeFileSync(join(dir, `${safe}.dom.html`), await browser.getPageSource());
  } catch {}
  try {
    await browser.saveScreenshot(join(dir, `${safe}.png`));
  } catch {}
  try {
    writeFileSync(join(dir, `${safe}.ui-health.json`), JSON.stringify(await health(), null, 2));
  } catch {}
  const fl = join(PROJECT, ".floatdaw", "frontend.log");
  if (existsSync(fl)) copyFileSync(fl, join(dir, `${safe}.frontend.log`));
}

describe("Event loss then resync: frontend converges to the authoritative backend", () => {
  afterEach(async function () {
    await browser.execute(() => {
      const hooks = (window as Window & { __FLOAT_TEST__?: { reset: () => void } }).__FLOAT_TEST__;
      hooks?.reset();
    }).catch(() => {});
    if (this.currentTest?.state === "failed") await saveFailure(this.currentTest.title);
  });

  before(async () => {
    try {
      await browser.waitUntil(
        async () =>
          browser.execute(() => Boolean(document.querySelector(".app-shell"))),
        {
          timeout: 30_000,
          timeoutMsg: "app shell did not render",
        },
      );
      await dismissProjectStartModal();
    } catch (error) {
      await saveFailure("app-shell-startup");
      throw error;
    }
    // Sanity: the test hooks must be present (test-mode frontend build).
    const hasHooks = await browser.execute(
      () => !!(window as Window & { __FLOAT_TEST__?: unknown }).__FLOAT_TEST__,
    );
    if (!hasHooks) throw new Error("test hooks missing: build the frontend with --mode test");
  });

  it("drops events during 'suspension', then recovers on resume", async () => {
    // Close the delivery gate: subsequent revision events are dropped frontend-side.
    await browser.execute(() =>
      (window as Window & { __FLOAT_TEST__?: { setEventDelivery: (b: boolean) => void } })
        .__FLOAT_TEST__!.setEventDelivery(false),
    );

    const before = await overview();
    // Advance the backend three times through the real UI Command path.
    await addTrack();
    await addTrack();
    await addTrack();

    await browser.waitUntil(async () => (await overview()).tracks.length >= before.tracks.length + 3, {
      timeout: 10_000,
      timeoutMsg: "backend did not advance 3 revisions",
    });
    const backend = await overview();

    // Wait until the frontend has observed and dropped every emitted revision;
    // reopening the gate before this point would let a queued event through.
    await waitForDroppedThrough(backend, "manual recovery");

    // Resume: reopen delivery and fire the resume trigger the app exposes.
    await browser.execute(() => {
      const t = (window as Window & {
        __FLOAT_TEST__?: { setEventDelivery: (b: boolean) => void; resync: (r: string) => void };
      }).__FLOAT_TEST__!;
      t.setEventDelivery(true);
      t.resync("manual");
    });

    await waitForConvergence(backend, "manual event-loss recovery");
  });

  it("recovers missed revisions through the real foreground focus trigger", async () => {
    await browser.execute(() =>
      (window as Window & { __FLOAT_TEST__?: { setEventDelivery: (b: boolean) => void } })
        .__FLOAT_TEST__!.setEventDelivery(false),
    );
    const before = await overview();
    await addTrack();
    await addTrack();
    await browser.waitUntil(async () => (await overview()).tracks.length >= before.tracks.length + 2, {
      timeout: 10_000,
      timeoutMsg: "backend did not advance while foreground events were gated",
    });
    const backend = await overview();
    await waitForDroppedThrough(backend, "foreground focus");

    await browser.execute(() => {
      (window as Window & { __FLOAT_TEST__?: { setEventDelivery: (b: boolean) => void } })
        .__FLOAT_TEST__!.setEventDelivery(true);
      window.dispatchEvent(new Event("focus"));
    });
    await waitForConvergence(backend, "foreground focus");
  });

  it("reloads from the authoritative snapshot after event loss", async () => {
    await browser.execute(() =>
      (window as Window & { __FLOAT_TEST__?: { setEventDelivery: (b: boolean) => void } })
        .__FLOAT_TEST__!.setEventDelivery(false),
    );
    const before = await overview();
    await addTrack();
    await addTrack();
    await browser.waitUntil(async () => (await overview()).tracks.length >= before.tracks.length + 2, {
      timeout: 10_000,
      timeoutMsg: "backend did not advance before reload",
    });
    const backend = await overview();
    await waitForDroppedThrough(backend, "reload");

    await browser.execute(() =>
      (window as Window & { __FLOAT_TEST__?: { setEventDelivery: (b: boolean) => void } })
        .__FLOAT_TEST__!.setEventDelivery(true),
    );
    await browser.refresh();
    await browser.waitUntil(
      async () =>
        browser.execute(
          () =>
            Boolean(document.querySelector(".app-shell")) &&
            Boolean((window as Window & { __FLOAT_TEST__?: unknown }).__FLOAT_TEST__),
        ),
      { timeout: 30_000, timeoutMsg: "app did not reinitialize after reload" },
    );
    await waitForConvergence(backend, "reload");
  });

  it("coalesces a foreground trigger burst instead of snapshot-storming", async () => {
    const before = (await health()) as {
      sync?: { executedCount?: number; coalescedCount?: number; debouncedCount?: number };
    };
    await browser.execute(() => {
      for (let index = 0; index < 20; index += 1) window.dispatchEvent(new Event("focus"));
    });
    await browser.waitUntil(async () => {
      const snapshot = (await health()) as { sync?: { resyncState?: string } };
      return snapshot.sync?.resyncState === "idle";
    }, { timeout: 10_000, timeoutMsg: "foreground resync burst did not drain" });

    const after = (await health()) as {
      sync?: { executedCount?: number; coalescedCount?: number; debouncedCount?: number };
    };
    const executedDelta = (after.sync?.executedCount ?? 0) - (before.sync?.executedCount ?? 0);
    const collapsedDelta =
      (after.sync?.coalescedCount ?? 0) - (before.sync?.coalescedCount ?? 0) +
      (after.sync?.debouncedCount ?? 0) - (before.sync?.debouncedCount ?? 0);
    expect(executedDelta).toBeLessThanOrEqual(2);
    expect(collapsedDelta).toBeGreaterThan(0);
  });
});
