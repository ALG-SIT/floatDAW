import type { MidiNote } from "./types";

/**
 * ピアノロールのノート入力: クリックとドラッグを分ける。
 * 押した瞬間は何も出さず、横に`DRAW_DRAG_THRESHOLD_PX`以上動かしたときだけ長さ指定
 * （ドラッグ）になる。閾値内のまま離したら前回の長さで置く。
 * 以前は押下で前回の長さのプレビューを出し、1px動くと最小の長さへ縮んでいた。
 */
export const DRAW_DRAG_THRESHOLD_PX = 5;

export interface DrawPress {
  /** 押下時のポインタ位置（CSSピクセル）。 */
  clientX: number;
  /** 前回の長さで置いたときのノート（プロジェクト座標）。 */
  note: MidiNote;
  /** 押下位置の開始tick（クリップ内座標）。 */
  startTick: number;
  /** 一度でも閾値を超えたら、戻しても長さ指定のまま。 */
  dragging: boolean;
}

/** 閾値を超えたかを判定し、超えたら以後ドラッグとして扱う。 */
export function updateDrawPress(press: DrawPress, clientX: number): boolean {
  if (!press.dragging && Math.abs(clientX - press.clientX) >= DRAW_DRAG_THRESHOLD_PX) press.dragging = true;
  return press.dragging;
}

/** ドラッグ中の長さ。終点（グリッドに揃えたtick）まで、最小長さ以上、クリップ末尾まで。 */
export function drawnNoteLength(startTick: number, snappedEndTick: number, clipLen: number, minimumLength: number): number {
  const end = Math.max(startTick + minimumLength, snappedEndTick);
  const len = Math.min(clipLen - startTick, end - startTick);
  return Math.max(Math.min(minimumLength, clipLen - startTick), len);
}
