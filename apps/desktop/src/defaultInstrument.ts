import { BUILTIN_INSTRUMENT_CATALOG } from "./builtinInstruments";
import type { TerminologyMode } from "./i18n";

/** かんたんモードの新規MIDIトラックに入る楽器（オーナー決定: ピアノ）。 */
export const EASY_MODE_DEFAULT_INSTRUMENT = "float.piano";

/**
 * 新規MIDIトラックの既定楽器（`float.xxx` 形式）を決める。
 * - かんたん: 常にピアノ。
 * - 詳細: 設定「既定の楽器」。未設定・不明なIDは「なし」＝空のMIDIトラック（null）。
 */
export function resolveDefaultInstrument(mode: TerminologyMode, configured: string | null | undefined): string | null {
  if (mode !== "technical") return EASY_MODE_DEFAULT_INSTRUMENT;
  if (!configured) return null;
  return BUILTIN_INSTRUMENT_CATALOG.some(item => item.id === configured) ? configured : null;
}

/** 空の（楽器なしの）MIDIトラックを作るコマンド一式。 */
export function makeAddEmptyMidiTrackCommand(trackId: string, name: string, label: string) {
  return { label, commands: [{ kind: "add_track" as const, payload: { id: trackId, kind: "midi" as const, name } }] };
}
