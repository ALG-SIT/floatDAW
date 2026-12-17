// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppUpdateSettings } from "./AppUpdateSettings";

// @ts-expect-error React act checks this test-environment flag.
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));
const base = { current_version: "0.4.0", unavailable: null, offer: null };
const offer = { version: "0.5.0", notes: "<b>Release notes</b>", verified: false };

let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  mockInvoke.mockReset();
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});
const mount = () => act(async () => root.render(<AppUpdateSettings />));
const click = async (name: string) => {
  const button = [...host.querySelectorAll("button")].find((candidate) => candidate.textContent === name);
  expect(button).toBeDefined();
  await act(async () => button?.click());
};

describe("manual app update", () => {
  it("explains an unconfigured build without requesting a release", async () => {
    mockInvoke.mockResolvedValue({ ...base, unavailable: "not_configured" });
    await mount();
    expect(host.textContent).toContain("Version 0.4.0");
    expect(host.textContent).toContain("no signing key or release source configured");
    expect(host.querySelector("button")).toBeNull();
    expect(mockInvoke.mock.calls).toEqual([["app_update_status"]]);
  });

  it("checks, downloads, then applies only on explicit user actions", async () => {
    mockInvoke.mockResolvedValueOnce(base)
      .mockResolvedValueOnce({ ...base, offer })
      .mockResolvedValueOnce({ ...base, offer: { ...offer, verified: true } })
      .mockResolvedValueOnce(undefined);
    await mount();
    expect(mockInvoke.mock.calls).toEqual([["app_update_status"]]);
    await click("Check for updates");
    expect(host.textContent).toContain("Version 0.5.0 is available");
    expect(host.textContent).toContain("<b>Release notes</b>");
    expect(host.querySelector("b")).toBeNull();
    await click("Download");
    expect(host.textContent).toContain("Ready to restart");
    expect(mockInvoke.mock.calls).toEqual([["app_update_status"], ["check_app_update"], ["download_app_update"]]);
    await click("Save and restart");
    expect(mockInvoke).toHaveBeenLastCalledWith("apply_app_update", { version: "0.5.0" });
    expect(host.querySelector("button")).toBeNull();
  });

  it("does not allow restart after a signature error", async () => {
    mockInvoke.mockResolvedValueOnce(base)
      .mockResolvedValueOnce({ ...base, offer })
      .mockRejectedValueOnce("signature_failed");
    await mount();
    await click("Check for updates");
    await click("Download");
    expect(host.querySelector('[role="alert"]')?.textContent).toContain("could not be verified");
    expect(host.querySelector("button")?.textContent).toBe("Download");
  });

  it("reports failed project save and requires a fresh verification", async () => {
    mockInvoke.mockResolvedValueOnce({ ...base, offer: { ...offer, verified: true } })
      .mockRejectedValueOnce("save_failed")
      .mockResolvedValueOnce({ ...base, offer });
    await mount();
    await click("Save and restart");
    expect(host.querySelector('[role="alert"]')?.textContent).toContain("could not be fully saved");
    expect(host.querySelector("button")?.textContent).toBe("Download");
  });
});
