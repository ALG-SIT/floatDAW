/**
 * WebdriverIO configuration for tauri-driver E2E tests.
 *
 * Prerequisites (run once before `npm run e2e`):
 *   cargo install tauri-driver
 *   npm run tauri -- build --debug --bundles app
 *
 * Then supply a project directory:
 *   FLOAT_PROJECT=/tmp/e2e.floatproj npm run e2e
 */
import type { Options } from "@wdio/types";

const APP = process.env.FLOAT_APP_PATH
  ?? "./src-tauri/target/debug/bundle/macos/Float DAW.app/Contents/MacOS/Float DAW";
const PROJECT = process.env.FLOAT_PROJECT ?? "/tmp/float-e2e.floatproj";
const WAV = process.env.FLOAT_WAV ?? "/tmp/float-e2e-test.wav";

export const config: Options.Testrunner = {
  runner: "local",
  port: 4445,
  specs: ["./e2e/**/*.spec.ts"],
  exclude: [],
  maxInstances: 1,
  capabilities: [
    {
      // tauri-driver exposes a WebDriver endpoint that wraps the desktop app
      "tauri:options": {
        application: APP,
        args: ["--project", PROJECT],
      },
    },
  ],
  logLevel: "warn",
  bail: 1,
  baseUrl: "tauri://localhost",
  waitforTimeout: 10000,
  connectionRetryTimeout: 60000,
  connectionRetryCount: 3,
  services: [
    [
      "tauri",
      {
        tauriDriverPath: "tauri-driver",
        // Project file is created by the test if it doesn't exist yet.
        createApplicationArgs: [],
      },
    ],
  ],
  framework: "mocha",
  reporters: ["spec"],
  mochaOpts: {
    ui: "bdd",
    timeout: 60000,
  },
  // Expose test constants to specs
  before() {
    process.env.FLOAT_WAV = WAV;
    process.env.FLOAT_PROJECT = PROJECT;
  },
};
