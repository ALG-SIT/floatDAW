/**
 * Pan の単位境界。
 *
 * バックエンド契約は -1..1 のまま変えない。UI の表示と全ての typed input は
 * 通常は整数 -100..100、共通ストリップでは -64..63 に変換する。
 */

/** バックエンドpan(-1..1)を整数パーセントへ。 */
export function panToPercent(pan: number): number {
  return Math.max(-100, Math.min(100, Math.round(pan * 100)));
}

/** 整数パーセント(-100..100)をバックエンドpan(-1..1)へ。範囲外はclamp。 */
export function percentToPan(percent: number): number {
  const clamped = Math.max(-100, Math.min(100, Math.round(percent)));
  return clamped === 0 ? 0 : clamped / 100;
}

/** ノブ脇の読み取り表示: C / L50 / R50。 */
export function formatPan(value: number): string {
  const percent = panToPercent(value);
  if (percent === 0) return "C";
  return `${percent < 0 ? "L" : "R"}${Math.abs(percent)}`;
}

const NUMBER = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)$/;

/**
 * 入力文字列を解釈する。数値(小数は四捨五入)・C・L<n>・R<n> を受け付け、範囲外はclamp。
 * 空・非数は null (= 何もしない)。
 */
export function parsePanEntry(raw: string): number | null {
  return parsePosition(raw, percentToPan);
}

function parsePosition(raw: string, convert: (n: number) => number): number | null {
  const text = raw.trim();
  if (text === "") return null;
  if (/^c$/i.test(text)) return 0;
  const side = /^([lr])\s*(\d+(?:\.\d*)?|\.\d+)$/i.exec(text);
  if (side) {
    const magnitude = Number(side[2]);
    if (!Number.isFinite(magnitude)) return null;
    return convert(side[1].toLowerCase() === "l" ? -magnitude : magnitude);
  }
  if (!NUMBER.test(text)) return null;
  const value = Number(text);
  return Number.isFinite(value) ? convert(value) : null;
}

/** Only strip labels and explicit input use asymmetric pan units. Never rescale stored values. */
export function formatStripPan(pan: number): string {
  const position = Math.round(Math.abs(pan) * (pan < 0 ? 64 : 63));
  return position === 0 ? "C" : `${pan < 0 ? "L" : "R"}${position}`;
}

export const STRIP_PAN_ENTRY = {
  toEntry: formatStripPan,
  exact: true,
  fromEntry: (raw: string) => parsePosition(raw, n => {
    const position = Math.min(63, Math.max(-64, Math.round(n)));
    return position / (position < 0 ? 64 : 63);
  }),
};

/** Knob の typed input 用: 値↔入力文字列の変換。入力欄は表示と同じ C / L35 / R35 で始める。 */
export const PAN_ENTRY = {
  toEntry: (pan: number): string => formatPan(pan),
  fromEntry: (raw: string): number | null => parsePanEntry(raw),
};
