// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { McpIntegrationsSection } from "./McpIntegrationsSection";
import SettingsModal from "./SettingsModal";
import { I18nProvider } from "../i18n";
import type { AppSettings } from "../types";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

let container: HTMLDivElement;
let root: Root;
let grants: { id: string; label: string }[];

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  grants = [{ id: "g1", label: "Existing client" }];
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    switch (command) {
      case "mcp_endpoint_info":
        return { url: "http://127.0.0.1:3210/mcp", executable_path: "/bin/float", project_path: "/p" };
      case "list_http_grants":
        return grants;
      case "approve_http_grant":
        grants = [...grants, { id: "g2", label: String(args?.label) }];
        return { grant: grants[1], token: "secret-token" };
      case "revoke_http_grant":
        grants = grants.filter((g) => g.id !== args?.grantId);
        return null;
      default:
        return null;
    }
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

async function renderSection() {
  await act(async () => {
    root.render(
      <I18nProvider>
        <McpIntegrationsSection />
      </I18nProvider>,
    );
  });
}

function button(label: string): HTMLButtonElement {
  const found = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === label);
  if (!found) throw new Error(`button not found: ${label}`);
  return found as HTMLButtonElement;
}

describe("McpIntegrationsSection", () => {
  it("shows the endpoint, connection snippets and existing grants", async () => {
    await renderSection();
    const text = container.textContent ?? "";
    expect(text).toContain("http://127.0.0.1:3210/mcp");
    expect(text).toContain("1 active grants");
    expect(text).toContain("Existing client");
    expect(text).toContain("streamable-http");
    expect(text).toContain("--mcp-stdio");
  });

  it("approves a client, reveals the one-time token and embeds it in the descriptor", async () => {
    await renderSection();
    await act(async () => button("Approve client").click());
    expect(mockInvoke).toHaveBeenCalledWith("approve_http_grant", { label: "External MCP client" });
    const text = container.textContent ?? "";
    expect(text).toContain("New bearer token (shown once)");
    expect(text).toContain("Bearer secret-token");
    expect(text).toContain("2 active grants");
  });

  it("revokes a grant and refreshes the list", async () => {
    await renderSection();
    await act(async () => button("Revoke").click());
    expect(mockInvoke).toHaveBeenCalledWith("revoke_http_grant", { grantId: "g1" });
    expect(container.textContent).toContain("0 active grants");
  });

  it("reports command failures instead of swallowing them", async () => {
    await renderSection();
    mockInvoke.mockRejectedValueOnce("grant limit reached");
    await act(async () => button("Approve client").click());
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("grant limit reached");
  });

  it("explains that a project is needed and disables actions when none is loaded", async () => {
    mockInvoke.mockImplementation(async (command: string) =>
      command === "mcp_endpoint_info" ? { url: null, executable_path: "/bin/float", project_path: null } : [],
    );
    await renderSection();
    expect(container.textContent).toContain("Open a project to manage MCP connections.");
    expect(button("Approve client").disabled).toBe(true);
    expect(container.querySelector('[role="alert"]')).toBeNull();
  });

  it("shows endpoint lookup failures in the error notice", async () => {
    mockInvoke.mockImplementation(async (command: string) => {
      if (command === "mcp_endpoint_info") throw "endpoint lookup failed";
      return [];
    });
    const spy = vi.spyOn(console, "error").mockImplementation(() => undefined);
    await renderSection();
    spy.mockRestore();
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("endpoint lookup failed");
  });

  it("falls back to the unbound label when no endpoint is available", async () => {
    mockInvoke.mockImplementation(async (command: string) =>
      command === "mcp_endpoint_info" ? { url: null, executable_path: null, project_path: null } : [],
    );
    await renderSection();
    expect(container.textContent).toContain("Not bound");
    expect(container.textContent).not.toContain("streamable-http");
  });
});

describe("SettingsModal integrations tab", () => {
  it("hosts the MCP section behind the Integrations tab", async () => {
    const settings: AppSettings = {
      general: { language: "en", terminology_mode: "friendly" },
      audio: {
        output_device: null,
        sample_rate: 48000,
        buffer_size: 256,
        default_input_device: null,
        metronome_volume: 0.8,
      },
      library: { loop_folders: [] },
      ai: {
        provider: null,
        endpoint: null,
        model: null,
        timeout_seconds: null,
        cloud_consent: false,
        jev_enabled: false,
        jev_endpoint: "https://api.typesafe.ai/v1/systemone",
        jev_model: "jev-latest",
        jev_cloud_consent: false,
        partner_reasoning: false,
      },
    } as AppSettings;
    await act(async () => {
      root.render(
        <I18nProvider>
          <SettingsModal
            settings={settings}
            outputDevices={[]}
            inputDevices={[]}
            onChangeLanguage={() => undefined}
            onChangeTerminology={() => undefined}
            onChangeTheme={() => undefined}
            onChangeAudio={() => undefined}
            onApplyAudio={() => undefined}
            onChangeAi={() => undefined}
            onClose={() => undefined}
            initialTab="integrations"
          />
        </I18nProvider>,
      );
    });
    expect(container.querySelector('[data-tab="integrations"]')?.getAttribute("aria-selected")).toBe("true");
    expect(container.textContent).toContain("External MCP server");
    expect(container.textContent).toContain("Existing client");
  });
});
