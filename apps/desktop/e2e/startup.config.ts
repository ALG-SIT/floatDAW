/** Native startup hub E2E configuration. The app runs without a project. */
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";

const APP =
  process.env.FLOAT_APP_PATH ??
  resolve(import.meta.dirname, "../../../target/debug/float-desktop");
// Never delete a caller-provided application configuration directory.
const CONFIG_DIR = mkdtempSync(join(tmpdir(), "float-startup-e2e-"));
const ARTIFACTS =
  process.env.FLOAT_E2E_ARTIFACTS ??
  resolve(import.meta.dirname, "../../../artifacts/ui-runs/startup-hub");

export const config: WebdriverIO.Config = {
  runner: "local",
  specs: ["./startup.spec.ts"],
  maxInstances: 1,
  capabilities: [
    {
      browserName: "tauri",
      "tauri:options": { application: APP, args: ["--no-audio"] },
      "wdio:tauriServiceOptions": {
        driverProvider: "embedded",
        appArgs: ["--no-audio"],
        captureBackendLogs: true,
        captureFrontendLogs: true,
        env: { FLOAT_TEST_ACTIVATE: "1", FLOAT_CONFIG_DIR: CONFIG_DIR },
      },
    },
  ],
  logLevel: "warn",
  bail: 0,
  waitforTimeout: 15000,
  connectionRetryTimeout: 60000,
  connectionRetryCount: 2,
  services: [["@wdio/tauri-service", { driverProvider: "embedded" }]],
  framework: "mocha",
  reporters: ["spec"],
  mochaOpts: { ui: "bdd", timeout: 90000 },
  async before(_capabilities, _specs, browser) {
    await browser.waitUntil(() => Boolean(browser.tauri), {
      timeout: 5000,
      timeoutMsg: "@wdio/tauri-service did not install browser.tauri",
    });
    Object.defineProperty(browser.tauri, "execute", {
      configurable: true,
      value: async () => [],
    });
  },
  onComplete() {
    rmSync(CONFIG_DIR, { recursive: true, force: true });
  },
  onPrepare() {
    mkdirSync(resolve(ARTIFACTS, "test-results"), { recursive: true });
    process.env.FLOAT_CONFIG_DIR = CONFIG_DIR;
    process.env.FLOAT_E2E_ARTIFACTS = ARTIFACTS;
  },
};
