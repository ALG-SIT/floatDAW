// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../i18n";
import { AiPartnerSettingsPage } from "./AiPartnerSettingsPage";
import type { PartnerAiSettings } from "../../partnerProviders";

// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const mockInvoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));

let container: HTMLDivElement;
let root: Root;
const onSave = vi.fn(async (_next: PartnerAiSettings) => true);

const setValue = (input: HTMLInputElement, value: string) => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
};
const dialog = () => container.querySelector<HTMLElement>('[role="dialog"].aiP-compatible')!;
const buttons = () => Array.from(dialog().querySelectorAll<HTMLButtonElement>(".aiP-actions button"));
const named = (label: string) => buttons().find(button => button.textContent === label)!;

async function open(ai: Partial<PartnerAiSettings> = {}, openAdd = true) {
  await act(async () => {
    root.render(
      <I18nProvider initialLanguage="en">
        <AiPartnerSettingsPage ai={{ provider: null, endpoint: null, model: null, ...ai } as PartnerAiSettings} initial={openAdd ? "compatible" : undefined} onSave={onSave} />
      </I18nProvider>,
    );
  });
}

describe("compatible endpoint dialog", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockInvoke.mockRejectedValue("offline");
    onSave.mockClear();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });
  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it("lays out test + result on the left and cancel + primary on the right, without delete when adding", async () => {
    await open();
    const row = dialog().querySelector(".aiP-actions")!;
    const start = row.querySelector(".aiP-actions-start")!;
    expect(Array.from(start.querySelectorAll("button")).map(b => b.textContent)).toEqual(["Test connection"]);
    expect(start.textContent).toContain("Not tested");
    // 右側は「キャンセル」「追加」の順で、左グループの外にある。
    const rest = Array.from(row.children).filter(child => child !== start).map(child => child.textContent);
    expect(rest).toEqual(["Cancel", "Add"]);
    expect(row.querySelector(".aiP-delete")).toBeNull();
  });

  it("adds a valid endpoint without requiring a successful connection test", async () => {
    await open();
    const [name, url] = Array.from(dialog().querySelectorAll<HTMLInputElement>("label input"));
    expect(named("Add").disabled).toBe(true); // 名前とURLが空の間だけ無効
    await act(async () => { setValue(name, "Local"); setValue(url, "http://127.0.0.1:8000/v1"); });
    expect(named("Add").disabled).toBe(false);
    await act(async () => { named("Add").click(); });
    // 接続テスト（モデル一覧の取得）を一度も呼ばずに保存へ進む。
    expect(JSON.stringify(mockInvoke.mock.calls)).not.toContain("127.0.0.1:8000");
    expect(onSave).toHaveBeenCalledTimes(1);
    const saved = onSave.mock.calls[0][0];
    expect(saved.connections?.[0]).toMatchObject({ name: "Local" });
  });

  it("keeps delete at the far left when editing and leaves the failed test result next to the test button", async () => {
    const provider = { open_ai_compatible: { id: "606c4313-a389-4eae-8c10-14967a15cc58", endpoint: "http://127.0.0.1:8000/v1" } };
    await open({ connections: [{ name: "Saved", provider }] } as Partial<PartnerAiSettings>, false);
    // 一覧の行から編集を開く
    await act(async () => { Array.from(container.querySelectorAll<HTMLElement>(".aiP-entry")).find(e => e.textContent?.includes("Saved"))?.querySelector<HTMLButtonElement>("button")?.click(); });
    const edit = dialog();
    expect(edit).not.toBeNull();
    const start = edit.querySelector(".aiP-actions-start")!;
    expect(start.firstElementChild?.classList.contains("aiP-delete")).toBe(true);
    await act(async () => { named("Test connection").click(); });
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)); });
    expect(start.querySelector('[role="alert"]')).not.toBeNull();
    expect(named("Save").disabled).toBe(false); // テスト失敗でも保存できる
  });
});
