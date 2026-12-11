import { defineConfig, devices } from "@playwright/test";

const port = Number(process.env.FLOAT_UI_TEST_PORT ?? 1420);
const baseURL = `http://127.0.0.1:${port}`;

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
    baseURL,
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    video: "retain-on-failure",
  },
  webServer: {
    command: `bun run dev --port ${port} --strictPort`,
    url: baseURL,
    reuseExistingServer: false,
    timeout: 30_000,
  },
  projects: [{
    name: "chromium",
    use: {
      ...devices["Desktop Chrome"],
      // Avoid intermittent locator stalls in Chromium Headless Shell on macOS.
      channel: process.platform === "darwin" ? "chromium" : undefined,
    },
  }],
});
