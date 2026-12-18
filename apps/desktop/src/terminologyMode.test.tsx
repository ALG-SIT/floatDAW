// @vitest-environment jsdom
// 操作レベル「詳細」では操作説明・機能説明・空状態の案内文を出さず、「かんたん」では従来どおり出す。
// エラー文とaria属性は対象外（どちらのモードでも残る）。
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { I18nProvider, useI18n, type TerminologyMode } from "./i18n";
import { en } from "./locales/en";
import { EmptyTimelinePrompt } from "./components/EmptyTimelinePrompt";
import { ContextInspector } from "./components/ContextInspector";
import Knob from "./components/Knob";

// @ts-expect-error React act support is enabled by the jsdom test environment.
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const withMode = (mode: TerminologyMode, node: React.ReactNode) =>
  renderToString(<I18nProvider initialLanguage="en" initialTerminologyMode={mode}>{node}</I18nProvider>);

function Probe() {
  const { isAdvanced, th, t } = useI18n();
  return <p data-testid="probe" data-advanced={String(isAdvanced)} data-th={th("knob.help")} data-t={t("knob.help")} />;
}

describe("useI18n の操作レベル", () => {
  it("かんたんでは th が説明文を返し、詳細では空文字を返す（t は常に返す）", () => {
    const easy = withMode("friendly", <Probe />);
    expect(easy).toContain('data-advanced="false"');
    expect(easy).toContain(`data-th="${en["knob.help"].slice(0, 12)}`);
    const advanced = withMode("technical", <Probe />);
    expect(advanced).toContain('data-advanced="true"');
    expect(advanced).toContain('data-th=""');
    expect(advanced).not.toContain('data-t=""');
  });

  it("保存済みの terminology_mode を設定から読み込んで反映する", async () => {
    const invoke = vi.fn(async () => ({ general: { language: "en", terminology_mode: "technical" } }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
    const container = document.createElement("div");
    const root = createRoot(container);
    await act(async () => root.render(<I18nProvider><Probe /></I18nProvider>));
    // 動的 import と invoke の完了を待つ（負荷で遅れても落ちないよう上限1秒でポーリング）。
    for (let waited = 0; waited < 1000 && container.querySelector('[data-testid="probe"]')?.getAttribute("data-advanced") !== "true"; waited += 20) {
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)); });
    }
    expect(container.querySelector('[data-testid="probe"]')?.getAttribute("data-advanced")).toBe("true");
    await act(async () => root.unmount());
    vi.doUnmock("@tauri-apps/api/core");
  });
});

describe("詳細モードで説明文を出さない", () => {
  const empty = (mode: TerminologyMode) => withMode(mode, <EmptyTimelinePrompt onImportFile={() => {}} onRecord={() => {}} onAskAI={() => {}} busy={false} />);

  it("空のタイムライン案内: 見出しと操作は残り、説明文だけ消える", () => {
    const easy = empty("friendly");
    const advanced = empty("technical");
    for (const key of ["emptyTimeline.subheading", "emptyTimeline.recordDetail", "emptyTimeline.importFileDetail", "emptyTimeline.aiHelpDetail", "emptyTimeline.drop"] as const) {
      expect(easy).toContain(en[key].replace(/'/g, "&#x27;"));
      expect(advanced).not.toContain(en[key].replace(/'/g, "&#x27;"));
    }
    expect(advanced).toContain(en["emptyTimeline.record"]);
  });

  it("選択なしのインスペクター: 見出しは残り、案内文が消える", () => {
    const node = <ContextInspector selection={{ kind: "none" }} sampleRate={48000} busy={false} onApplyBatch={() => {}} onOpenPartner={() => {}} onShowDeviceChain={() => {}} />;
    expect(withMode("friendly", node)).toContain(en["contextInspector.noSelection.detail"]);
    const advanced = withMode("technical", node);
    expect(advanced).not.toContain(en["contextInspector.noSelection.detail"]);
    expect(advanced).toContain(en["contextInspector.noSelection.heading"]);
  });

  it("ノブのツールチップ: 値は残り、操作説明（knob.help）だけ消える。aria-label は変わらない", () => {
    const knob = <Knob label="Pan" value={0} min={-1} max={1} defaultValue={0} onChange={() => {}} onCommit={() => {}} />;
    const easy = withMode("friendly", knob);
    const advanced = withMode("technical", knob);
    expect(easy).toContain(en["knob.help"].slice(0, 12));
    expect(advanced).not.toContain(en["knob.help"].slice(0, 12));
    expect(advanced).not.toContain(" · ");
    const aria = (html: string) => [...html.matchAll(/aria-label="([^"]*)"/g)].map(match => match[1]);
    expect(aria(advanced)).toEqual(aria(easy));
  });
});
