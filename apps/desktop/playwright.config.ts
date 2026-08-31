import { defineConfig, devices } from "@playwright/test";

/**
 * Browser-level UI tests. These deliberately exercise the React application
 * through the same Tauri IPC contract it uses in the desktop webview, while a
 * deterministic in-page backend fixture supplies the contract in Chromium.
 * Native-webview coverage remains in `e2e/` (WebdriverIO).
 */
export default defineConfig({
  testDir: "./playwright",
  fullyParallel: false,
  forbidOnly: Boolean(process.env.CI),
  retries: process.env.CI ? 2 : 0,
  reporter: process.env.CI ? [["html", { open: "never" }], ["line"]] : "list",
  use: {
    baseURL: "http://127.0.0.1:1420",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    video: "retain-on-failure",
  },
  webServer: {
    command: "npm run dev",
    url: "http://127.0.0.1:1420",
    reuseExistingServer: !process.env.CI,
    timeout: 30_000,
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
});
