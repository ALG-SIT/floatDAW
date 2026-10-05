// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SaveTemplateModal } from "./SaveTemplateModal";
import { I18nProvider } from "../i18n";
import type { ProjectTemplateEntry } from "../types";

// Mock Tauri invoke
const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

function triggerInputChange(element: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const prototype =
    element instanceof HTMLTextAreaElement
      ? window.HTMLTextAreaElement.prototype
      : window.HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(prototype, "value")?.set;
  if (setter) {
    setter.call(element, value);
  } else {
    element.value = value;
  }
  element.dispatchEvent(new Event("input", { bubbles: true }));
  element.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("SaveTemplateModal", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    mockInvoke.mockReset();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
  });

  const renderModal = async (
    props: { onClose: () => void; onSaved?: (entry: ProjectTemplateEntry) => void },
    lang: "en" | "ja" = "en",
  ) => {
    await act(async () => {
      root.render(
        <I18nProvider initialLanguage={lang}>
          <SaveTemplateModal {...props} />
        </I18nProvider>,
      );
    });
  };

  it("renders accessible dialog in English and Japanese", async () => {
    const onClose = vi.fn();
    await renderModal({ onClose }, "ja");

    const dialog = container.querySelector('[data-testid="save-template-dialog"]');
    expect(dialog).not.toBeNull();
    expect(dialog?.getAttribute("role")).toBe("dialog");
    expect(dialog?.getAttribute("aria-modal")).toBe("true");

    expect(container.textContent).toContain("プロジェクトをテンプレートとして保存");
    expect(container.textContent).toContain("テンプレート名");
    expect(container.textContent).toContain("説明（任意）");

    const nameInput = container.querySelector<HTMLInputElement>("input");
    expect(nameInput).not.toBeNull();
    expect(nameInput?.placeholder).toBe("わかりやすいテンプレート名を入力");

    const submitBtn = container.querySelector<HTMLButtonElement>('button[type="submit"]');
    expect(submitBtn?.disabled).toBe(true);
  });

  it("submits save_project_template with entered name and description", async () => {
    const onClose = vi.fn();
    const onSaved = vi.fn();
    const savedEntry: ProjectTemplateEntry = {
      id: "user:ambient",
      name: "Ambient Setup",
      description: "Reverb and delay ready on master.",
      factory_key: null,
      kind: "template",
      user_created: true,
      required_plugins: [],
    };

    mockInvoke.mockResolvedValueOnce(savedEntry);

    await renderModal({ onClose, onSaved }, "en");

    const nameInput = container.querySelector<HTMLInputElement>("input");
    const descInput = container.querySelector<HTMLTextAreaElement>("textarea");
    const submitBtn = container.querySelector<HTMLButtonElement>('button[type="submit"]');
    const form = container.querySelector("form");

    expect(nameInput).not.toBeNull();
    expect(descInput).not.toBeNull();
    expect(submitBtn).not.toBeNull();

    await act(async () => {
      triggerInputChange(nameInput!, "Ambient Setup");
      triggerInputChange(descInput!, "Reverb and delay ready on master.");
    });

    expect(submitBtn?.disabled).toBe(false);

    // Submit form
    await act(async () => {
      form?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });

    expect(mockInvoke).toHaveBeenCalledWith("save_project_template", {
      name: "Ambient Setup",
      description: "Reverb and delay ready on master.",
    });
    expect(onSaved).toHaveBeenCalledWith(savedEntry);
    expect(onClose).toHaveBeenCalled();
  });

  it("displays inline error when save_project_template fails", async () => {
    const onClose = vi.fn();
    mockInvoke.mockRejectedValueOnce(
      new Error("enter a name of 1–120 characters and a description of at most 2000 characters"),
    );

    await renderModal({ onClose }, "en");

    const nameInput = container.querySelector<HTMLInputElement>("input");
    const form = container.querySelector("form");

    expect(nameInput).not.toBeNull();

    await act(async () => {
      triggerInputChange(nameInput!, "Invalid Template");
    });

    await act(async () => {
      form?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });

    expect(container.textContent).toContain(
      "enter a name of 1–120 characters and a description of at most 2000 characters",
    );
    expect(onClose).not.toHaveBeenCalled();
  });

  it("closes from the single header x and has no duplicate footer close", async () => {
    const onClose = vi.fn();
    await renderModal({ onClose }, "en");
    const closeButtons = container.querySelectorAll<HTMLButtonElement>("button[aria-label='Close']");
    expect(closeButtons).toHaveLength(1);
    expect(closeButtons[0].closest(".save-template-header")).not.toBeNull();
    expect(container.querySelector(".save-template-actions")?.textContent).not.toContain("Close");
    await act(async () => closeButtons[0].click());
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("closes on Escape key", async () => {
    const onClose = vi.fn();
    await renderModal({ onClose });

    const dialog = container.querySelector<HTMLDivElement>('[data-testid="save-template-dialog"]');
    await act(async () => {
      dialog?.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
      );
    });

    expect(onClose).toHaveBeenCalled();
  });

  it("restores the opener and closes from the backdrop", async () => {
    const trigger = document.createElement("button");
    document.body.appendChild(trigger);
    trigger.focus();
    const onClose = vi.fn();
    await renderModal({ onClose });

    const dialog = container.querySelector<HTMLDivElement>("[role='dialog']")!;
    await act(async () => triggerInputChange(dialog.querySelector<HTMLInputElement>("input")!, "Template"));
    expect(document.activeElement).toBe(dialog.querySelector("input"));

    const backdrop = container.querySelector<HTMLDivElement>("[data-testid='save-template-backdrop']")!;
    await act(async () => {
      backdrop.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    });
    expect(onClose).toHaveBeenCalledOnce();

    act(() => root.unmount());
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });

  it("shows save progress and prevents dismissal while the request is pending", async () => {
    let resolveSave!: (entry: ProjectTemplateEntry) => void;
    mockInvoke.mockImplementationOnce(() => new Promise<ProjectTemplateEntry>((resolve) => { resolveSave = resolve; }));
    const onClose = vi.fn();
    await renderModal({ onClose });
    const input = container.querySelector<HTMLInputElement>("input")!;
    const form = container.querySelector("form")!;
    await act(async () => triggerInputChange(input, "Template"));
    await act(async () => form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));

    expect(container.textContent).toContain("Saving template…");
    expect(container.querySelector<HTMLButtonElement>("button[type='submit']")?.disabled).toBe(true);
    expect(container.querySelector<HTMLButtonElement>("button[aria-label='Close']")?.disabled).toBe(true);
    const backdrop = container.querySelector<HTMLDivElement>("[data-testid='save-template-backdrop']")!;
    await act(async () => backdrop.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })));
    expect(onClose).not.toHaveBeenCalled();

    const entry: ProjectTemplateEntry = {
      id: "user:template", name: "Template", description: "", factory_key: null,
      kind: "template", user_created: true, required_plugins: [],
    };
    await act(async () => resolveSave(entry));
    expect(onClose).toHaveBeenCalledOnce();
  });
});
