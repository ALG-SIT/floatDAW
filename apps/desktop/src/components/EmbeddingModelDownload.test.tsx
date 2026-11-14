// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EmbeddingModelDownload } from "./SettingsModal";
import { I18nProvider } from "../i18n";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

const missing = {
  installed: false,
  downloadable: true,
  downloading: false,
  downloaded_bytes: 0,
  total_bytes: 1_161_795_587,
  error: null,
};

let container: HTMLDivElement;
let root: Root;

async function render() {
  await act(async () => {
    root.render(<I18nProvider initialLanguage="en"><EmbeddingModelDownload /></I18nProvider>);
  });
}

describe("EmbeddingModelDownload", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    mockInvoke.mockReset();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });
  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    vi.useRealTimers();
  });

  it("offers the download with its size when the model is missing", async () => {
    mockInvoke.mockResolvedValue(missing);
    await render();
    expect(container.textContent).toContain("1.16 GB");
    expect(container.querySelector("button")?.textContent).toBe("Download model");
  });

  it("starts the download and follows its progress until the model is installed", async () => {
    let state = { ...missing };
    mockInvoke.mockImplementation(async (command: string) => {
      if (command === "download_embedding_model") state = { ...state, downloading: true, downloaded_bytes: 0 };
      return state;
    });
    await render();
    await act(async () => { container.querySelector("button")!.click(); });
    expect(mockInvoke).toHaveBeenCalledWith("download_embedding_model");
    state = { ...state, downloaded_bytes: 580_000_000 };
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(container.querySelector("progress")?.getAttribute("value")).toBe("580000000");
    expect(container.textContent).toContain("0.58 / 1.16 GB");
    state = { ...state, downloading: false, installed: true, downloadable: false };
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(container.textContent).toBe("");
  });

  it("shows a failed download with a retry button", async () => {
    mockInvoke.mockResolvedValue({ ...missing, error: "model.safetensors: HTTP 503" });
    await render();
    expect(container.querySelector("[role=alert]")).not.toBeNull();
    expect(container.querySelector("button")?.textContent).toBe("Retry download");
  });

  it("stays hidden when the model is installed or configured outside the app", async () => {
    mockInvoke.mockResolvedValue({ ...missing, installed: true, downloadable: false });
    await render();
    expect(container.textContent).toBe("");
    mockInvoke.mockResolvedValue({ ...missing, downloadable: false });
    await render();
    expect(container.textContent).toBe("");
  });
});
