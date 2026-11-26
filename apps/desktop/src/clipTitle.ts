import type { TimelinePalette } from "./timelinePalette";

type Rgb = readonly [number, number, number];

/** Opacity of the title band over the clip body; the body still shows through. */
export const CLIP_TITLE_ALPHA = 0.75;
/** WCAG AA for the 11–12px title text. */
const MIN_CONTRAST = 4.5;
const LIGHT_TEXT: Rgb = [1, 1, 1];
const DARK_TEXT: Rgb = [0.08, 0.08, 0.08];

function parseHex(hex: string): Rgb {
  return [parseInt(hex.slice(1, 3), 16) / 255, parseInt(hex.slice(3, 5), 16) / 255, parseInt(hex.slice(5, 7), 16) / 255];
}

function luminance([r, g, b]: Rgb): number {
  const lin = (v: number) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

export function contrast(a: Rgb, b: Rgb): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

const mix = (a: Rgb, b: Rgb, t: number): Rgb => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
const css = ([r, g, b]: Rgb, alpha = 1) => `rgba(${Math.round(r * 255)}, ${Math.round(g * 255)}, ${Math.round(b * 255)}, ${alpha})`;

/** The WebGL clip body colour under the title, computed exactly as the renderer does. */
export function clipBodyColor(clipHex: string, palette: TimelinePalette, selected: boolean, muted: boolean): Rgb {
  if (muted) return [palette.clipMuted[0], palette.clipMuted[1], palette.clipMuted[2]];
  const [r, g, b] = parseHex(clipHex);
  if (selected) return [r * palette.selectedTint, g * palette.selectedTint, b * palette.selectedTint];
  const [scale, offset] = palette.clipTint;
  return [r * scale + offset, g * scale + offset, b * scale + offset];
}

/**
 * Picks a translucent title band that keeps the track hue and readable text.
 * The band starts as the track colour slightly shaded; if neither text colour reaches AA over
 * the composited band, it moves toward black (for white text) or white (for dark text) in small
 * steps, so the hue stays as strong as legibility allows.
 */
export function clipTitleColors(trackHex: string, body: Rgb): { background: string; color: string } {
  const track = parseHex(trackHex);
  const composite = (band: Rgb): Rgb => mix(body, band, CLIP_TITLE_ALPHA);
  const base = mix(track, [0, 0, 0], 0.3);
  const lightText = contrast(composite(base), LIGHT_TEXT) >= contrast(composite(base), DARK_TEXT);
  const text = lightText ? LIGHT_TEXT : DARK_TEXT;
  const target: Rgb = lightText ? [0, 0, 0] : [1, 1, 1];
  let band = base;
  for (let step = 0; step < 20 && contrast(composite(band), text) < MIN_CONTRAST; step++) {
    band = mix(band, target, 0.08);
  }
  return { background: css(band, CLIP_TITLE_ALPHA), color: css(text) };
}
