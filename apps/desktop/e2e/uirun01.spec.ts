/**
 * UIRUN-01 regression test: backend state and rendered UI must agree.
 *
 * Flow:
 *   1. App launches with a fresh --project directory and renders the shell.
 *   2. The "+ audio track" button is pressed through the real UI event path
 *      (WebDriver element click — NOT a direct backend invoke).
 *   3. The resident bridge (read-only state oracle) must report tracks == 1.
 *   4. The DOM must render track count 1 and the same revision as the backend.
 *   5. The UI health snapshot must show the projection pipeline completed:
 *      received → applied → React commit → frame painted.
 *
 * On failure the afterEach hook saves DOM, screenshot, UI health, frontend.log
 * and bridge state into $FLOAT_E2E_ARTIFACTS/test-results/.
 */
import { copyFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import type { Browser } from "webdriverio";
import { dismissProjectStartModal } from "./startupHelper";

declare const browser: Browser;

const PROJECT = process.env.FLOAT_PROJECT ?? "/tmp/float-e2e-uirun01.floatproj";
const ARTIFACTS =
  process.env.FLOAT_E2E_ARTIFACTS ?? "/tmp/float-e2e-artifacts";

interface BridgeOverview {
  revision: number;
  tracks: unknown[];
}

/** Calls the resident bridge (newline-delimited JSON over a Unix socket). */
function bridgeCall<T>(op: string, input?: unknown): Promise<T> {
  const discovery = JSON.parse(
    readFileSync(join(PROJECT, ".floatdaw", "bridge.json"), "utf8"),
  ) as { socket_path: string; token: string };
  return new Promise<T>((resolvePromise, reject) => {
    const socket = connect(discovery.socket_path);
    let buffer = "";
    socket.on("connect", () => {
      const envelope = {
        token: discovery.token,
        session_id: randomUUID(),
        request: input === undefined ? { op } : { op, input },
      };
      socket.write(`${JSON.stringify(envelope)}\n`);
    });
    socket.on("data", (chunk) => {
      buffer += chunk.toString();
      if (buffer.endsWith("\n")) {
        socket.end();
        try {
          const parsed = JSON.parse(buffer) as { result: T; error: unknown };
          if (parsed.error) reject(new Error(JSON.stringify(parsed.error)));
          else resolvePromise(parsed.result);
        } catch (error) {
          reject(error as Error);
        }
      }
    });
    socket.on("error", reject);
    setTimeout(() => {
      socket.destroy();
      reject(new Error("bridge call timed out"));
    }, 10_000);
  });
}

async function bridgeOverview(): Promise<BridgeOverview> {
  return bridgeCall<BridgeOverview>("get_project_overview");
}

async function uiHealth(): Promise<Record<string, unknown>> {
  return browser.execute(() => {
    const health = (
      window as Window & {
        __FLOAT_UI_HEALTH__?: { snapshot: () => Record<string, unknown> };
      }
    ).__FLOAT_UI_HEALTH__;
    return health ? health.snapshot() : { missing: true };
  });
}

async function saveFailureArtifacts(name: string): Promise<void> {
  const dir = join(ARTIFACTS, "test-results");
  const safe = name.replace(/[^a-z0-9-]+/gi, "_").slice(0, 80);
  try {
    writeFileSync(join(dir, `${safe}.dom.html`), await browser.getPageSource());
  } catch {
    /* browser may be gone */
  }
  try {
    await browser.saveScreenshot(join(dir, `${safe}.png`));
  } catch {
    /* screenshot unsupported / session gone */
  }
  try {
    writeFileSync(
      join(dir, `${safe}.ui-health.json`),
      JSON.stringify(await uiHealth(), null, 2),
    );
  } catch {
    /* ignore */
  }
  try {
    writeFileSync(
      join(dir, `${safe}.bridge.json`),
      JSON.stringify(await bridgeOverview(), null, 2),
    );
  } catch {
    /* bridge may be gone */
  }
  const frontendLog = join(PROJECT, ".floatdaw", "frontend.log");
  if (existsSync(frontendLog)) {
    copyFileSync(frontendLog, join(dir, `${safe}.frontend.log`));
  }
}

describe("UIRUN-01: backend state and rendered UI stay in sync", () => {
  afterEach(async function () {
    if (this.currentTest?.state === "failed") {
      await saveFailureArtifacts(this.currentTest.title);
    }
  });

  before(async () => {
    try {
      await browser.waitUntil(
        async () =>
          browser.execute(() => Boolean(document.querySelector(".app-shell"))),
        { timeout: 30_000, timeoutMsg: "app shell did not render" },
      );
      await dismissProjectStartModal();
    } catch (error) {
      await saveFailureArtifacts("app-shell-startup");
      throw error;
    }
  });

  it("renders the initial projection (statusbar present, heartbeat alive)", async () => {
    const statusbar = await browser.$("[data-testid=statusbar-tracks]");
    await statusbar.waitForExist({ timeout: 15_000 });
    expect(await statusbar.getAttribute("data-track-count")).toBe("0");

    const beat1 = (await uiHealth()).frontendHeartbeat as number;
    await browser.waitUntil(
      async () =>
        ((await uiHealth()).frontendHeartbeat as number) > beat1,
      { timeout: 5_000, timeoutMsg: "frontend heartbeat stopped advancing" },
    );
  });

  it("AddTrack via the real UI click reaches the backend AND the screen", async () => {
    const before = await bridgeOverview();
    expect(before.tracks.length).toBe(0);

    await dismissProjectStartModal();
    const button = await browser.$("[data-testid=add-track]");
    await button.waitForClickable({ timeout: 15_000 });
    await button.click();
    const choice = await browser.$("[data-testid=add-track-audio-choice]");
    await choice.waitForClickable({ timeout: 15_000 });
    await choice.click();

    // 1) Backend must commit.
    await browser.waitUntil(
      async () => (await bridgeOverview()).tracks.length === 1,
      { timeout: 10_000, timeoutMsg: "backend never committed AddTrack" },
    );
    const backend = await bridgeOverview();

    // 2) The DOM must render the new track count (UIRUN-01 detector).
    const statusbar = await browser.$("[data-testid=statusbar-tracks]");
    await browser.waitUntil(
      async () => (await statusbar.getAttribute("data-track-count")) === "1",
      {
        timeout: 10_000,
        timeoutMsg:
          "UIRUN-01: backend has 1 track but the DOM still renders 0 tracks",
      },
    );

    // 3) Rendered revision must match the backend revision.
    expect(Number(await statusbar.getAttribute("data-revision"))).toBe(
      backend.revision,
    );

    // 4) The projection pipeline must have completed through paint.
    await browser.waitUntil(
      async () => {
        const health = await uiHealth();
        return (
          (health.appliedProjectionRevision as number) >= backend.revision &&
          (health.lastReactCommitRevision as number) >= backend.revision &&
          (health.lastPaintedRevision as number) >= backend.revision
        );
      },
      {
        timeout: 10_000,
        timeoutMsg: "projection pipeline did not complete through FramePainted",
      },
    );

    const health = await uiHealth();
    expect((health.unhandledErrors as unknown[]).length).toBe(0);
    expect(health.pendingCommandCount).toBe(0);
  });
});
