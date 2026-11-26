import { currentResolvedTheme } from "./theme";
import type { ResolvedTheme } from "./theme";

type RGBA = [number, number, number, number];

/** Theme-dependent timeline colors; WebGL quads take [r, g, b, a], the 2D overlay CSS strings. */
export interface TimelinePalette {
  laneBg: RGBA;
  laneSep: RGBA;
  clipMuted: RGBA;
  waveform: RGBA;
  loopBoundary: RGBA;
  rulerBg: RGBA;
  midiNote: RGBA;
  /** Unselected clip body = track color * clipTint[0] + clipTint[1]. */
  clipTint: [number, number];
  /** Selected clip body = track color * selectedTint. */
  selectedTint: number;
  rulerFill: string;
  rulerText: string;
}

const LIGHT_PALETTE: TimelinePalette = {
  laneBg: [0.977, 0.97, 0.955, 1],
  laneSep: [0.95, 0.94, 0.92, 1],
  clipMuted: [0.78, 0.77, 0.74, 1],
  waveform: [0.32, 0.27, 0.24, 0.7],
  loopBoundary: [0.3, 0.27, 0.24, 0.28],
  rulerBg: [0.977, 0.97, 0.955, 1],
  midiNote: [0.26, 0.29, 0.25, 0.8],
  clipTint: [0.65, 0.35],
  selectedTint: 1,
  rulerFill: "#f9f7f4",
  rulerText: "#66625c",
};

const DARK_PALETTE: TimelinePalette = {
  laneBg: [0.086, 0.086, 0.094, 1],
  laneSep: [0.133, 0.133, 0.149, 1],
  clipMuted: [0.29, 0.28, 0.26, 1],
  waveform: [0.95, 0.93, 0.9, 0.7],
  loopBoundary: [0.92, 0.89, 0.84, 0.22],
  rulerBg: [0.086, 0.086, 0.094, 1],
  midiNote: [0.95, 0.96, 0.93, 0.82],
  clipTint: [0.5, 0.06],
  selectedTint: 0.78,
  rulerFill: "#161618",
  rulerText: "#9c9ca4",
};

/** Palette for the theme currently painted on the document. */
export function timelinePalette(theme: ResolvedTheme = currentResolvedTheme()): TimelinePalette {
  return theme === "dark" ? DARK_PALETTE : LIGHT_PALETTE;
}
