/**
 * WebdriverIO configuration for Float DAW native E2E on macOS.
 *
 * Uses @wdio/tauri-service 1.2.0 with the *embedded* driver provider:
 * the app links tauri-plugin-wdio-webdriver (debug builds only), which runs a
 * W3C WebDriver server inside the app — no external tauri-driver is needed and
 * macOS/WKWebView is fully supported.
 *
 * Prerequisites (test build ONLY — never a production build):
 *   npm run e2e:build   # tsc + `vite build --mode test` + `cargo build --features e2e -c tauri.test.conf.json`
 *
 * Run:
 *   npm run e2e
 *
 * The app must be foregrounded for macOS to keep WebContent awake; the harness
 * sets FLOAT_TEST_ACTIVATE so the (test-gated) app-activation path runs. This is
 * a TEST concern: production launches never force-foreground.
 */
import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync } from "node:fs";
import { resolve } from "node:path";

const APP =
  process.env.FLOAT_APP_PATH ??
  resolve(import.meta.dirname, "../../../target/debug/float-desktop");
const PROJECT = process.env.FLOAT_PROJECT ?? "/tmp/float-e2e-uirun01.floatproj";
const ARTIFACTS =
  process.env.FLOAT_E2E_ARTIFACTS ??
  resolve(import.meta.dirname, "../../../artifacts/ui-runs/20260717-ui-resync");

function stopStrayTestApps(): void {
  const pattern = "float-desktop --project /tmp/float-e2e";
  try {
    execFileSync("pkill", ["-f", pattern], { stdio: "ignore" });
  } catch {
    /* no matching test app */
  }
  const deadline = Date.now() + 5_000;
  const sleeper = new Int32Array(new SharedArrayBuffer(4));
  while (Date.now() < deadline) {
    try {
      execFileSync("pgrep", ["-f", pattern], { stdio: "ignore" });
      Atomics.wait(sleeper, 0, 0, 50);
    } catch {
      return;
    }
  }
  throw new Error("stale Float DAW E2E process did not exit within 5s");
}

export const config: WebdriverIO.Config = {
  runner: "local",
  // uirun01: backend<->DOM agreement on AddTrack. resync: event-loss recovery.
  specs: ["./uirun01.spec.ts", "./resync.spec.ts"],
  exclude: [],
  maxInstances: 1,
  capabilities: [
    {
      browserName: "tauri",
      "tauri:options": {
        application: APP,
        args: ["--project", PROJECT, "--new-project"],
      },
      // The embedded provider reads launch args from appArgs (tauri:options.args
      // is only honoured by the external tauri-driver provider).
      "wdio:tauriServiceOptions": {
        driverProvider: "embedded",
        appArgs: ["--project", PROJECT, "--new-project"],
        captureBackendLogs: true,
        captureFrontendLogs: true,
        backendLogLevel: "debug",
        frontendLogLevel: "debug",
        // Foreground the app so macOS keeps WebContent awake during the run.
        env: { FLOAT_TEST_ACTIVATE: "1" },
      },
    },
  ],
  logLevel: "warn",
  bail: 0,
  waitforTimeout: 15000,
  connectionRetryTimeout: 60000,
  connectionRetryCount: 2,
  services: [
    [
      "@wdio/tauri-service",
      {
        driverProvider: "embedded",
        captureBackendLogs: true,
        captureFrontendLogs: true,
      },
    ],
  ],
  framework: "mocha",
  reporters: ["spec"],
  mochaOpts: {
    ui: "bdd",
    timeout: 90000,
  },
  async before(_capabilities, _specs, browser) {
    // The v1.2.0 service's automatic focus probe still calls the removed
    // legacy `plugin:wdio` API. The embedded provider already owns the sole
    // WebDriver window, so report no auxiliary Tauri windows and let normal
    // W3C element commands proceed without a 30-second failed IPC probe before
    // every lookup. Tests intentionally use browser.execute / real UI actions,
    // not browser.tauri.execute.
    // Config and service `before` hooks are started together by WebdriverIO.
    // Wait for the service to install its API instead of racing the assignment.
    await browser.waitUntil(() => Boolean(browser.tauri), {
      timeout: 5_000,
      timeoutMsg: "@wdio/tauri-service did not install browser.tauri",
    });
    Object.defineProperty(browser.tauri, "execute", {
      configurable: true,
      value: async () => [],
    });
  },
  onPrepare() {
    // Fresh project per run so the AddTrack assertion starts from zero tracks.
    stopStrayTestApps();
    rmSync(PROJECT, { recursive: true, force: true });
    mkdirSync(resolve(ARTIFACTS, "test-results"), { recursive: true });
    process.env.FLOAT_PROJECT = PROJECT;
    process.env.FLOAT_E2E_ARTIFACTS = ARTIFACTS;
  },
  onComplete() {
    // The embedded provider owns the app process, but be defensive about strays.
    stopStrayTestApps();
  },
};
