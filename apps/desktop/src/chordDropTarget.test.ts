// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { chordDropTrackAt } from "./chordDropTarget";

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return { left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON() {} } as DOMRect;
}

/** 高さ 400px の見える範囲に、1000px 分のトラック一覧が入っている。 */
function arrangement() {
  const viewport = document.createElement("div");
  viewport.className = "timeline-viewport";
  const container = document.createElement("div");
  viewport.append(container);
  document.body.append(viewport);
  viewport.getBoundingClientRect = () => rect(0, 100, 800, 400);
  container.getBoundingClientRect = () => rect(0, 100, 800, 1000);
  Object.defineProperty(container, "offsetWidth", { value: 800 });
  const layouts = Array.from({ length: 10 }, (_, index) => ({ trackId: `t${index}`, top: index * 100, height: 100 }));
  const tracks = layouts.map(layout => ({ track_id: layout.trackId, kind: "midi" }));
  const at = (x: number, y: number) => chordDropTrackAt(container, layouts, tracks, 100, x, y);
  return { at, dispose: () => viewport.remove() };
}

describe("chordDropTrackAt", () => {
  it("見えている範囲のトラックを返す", () => {
    const { at, dispose } = arrangement();
    expect(at(200, 350)?.trackId).toBe("t2");
    dispose();
  });

  it("スクロールで隠れた位置（アレンジ画面の外）では置き先を返さない", () => {
    const { at, dispose } = arrangement();
    expect(at(200, 650)).toBeNull();
    expect(at(900, 350)).toBeNull();
    dispose();
  });
});
