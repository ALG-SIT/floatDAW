import { currentResolvedTheme, type ResolvedTheme } from "./theme";
import type { TimelinePalette } from "./timelinePalette";

type Rgb = readonly [number, number, number];

/** Minimum contrast for the 11–12px title text over the actual clip body. */
const MIN_CONTRAST = 5;
export const MUTED_CLIP_SATURATION = 0.4;
const BLACK: Rgb = [0, 0, 0];
const WHITE: Rgb = [1, 1, 1];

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
const channel8 = (channel: number) => Math.round(channel * 255);
const quantized = ([r, g, b]: Rgb): Rgb => [channel8(r) / 255, channel8(g) / 255, channel8(b) / 255];
const css = (color: Rgb) => `rgb(${color.map(channel8).join(", ")})`;

function untilContrast(start: Rgb, toward: Rgb, meetsContrast: (color: Rgb) => boolean): Rgb {
  let color = start;
  for (let step = 0; step < 30; step++) {
    if (meetsContrast(quantized(color))) return color;
    color = mix(color, toward, 0.08);
  }
  return meetsContrast(quantized(color)) ? color : toward;
}

/** The WebGL clip body colour under the title, computed exactly as the renderer does. */
export function clipBodyColor(clipHex: string, palette: TimelinePalette, selected: boolean, muted: boolean): Rgb {
  if (muted) return [palette.clipMuted[0], palette.clipMuted[1], palette.clipMuted[2]];
  const [r, g, b] = parseHex(clipHex);
  if (selected) return [r * palette.selectedTint, g * palette.selectedTint, b * palette.selectedTint];
  const [scale, offset] = palette.clipTint;
  return [r * scale + offset, g * scale + offset, b * scale + offset];
}

/** Draws the title directly over the body, with an outline only if no solid text colour can reach 5:1. */
export function clipTitleColors(
  trackHex: string,
  body: Rgb,
  theme: ResolvedTheme = currentResolvedTheme(),
  mutedOverlay = false,
): { background: string; color: string; WebkitTextStrokeColor?: string; WebkitTextStrokeWidth?: string; paintOrder?: string } {
  const track = parseHex(trackHex);
  const preferred = theme === "light" ? BLACK : WHITE;
  const opposite = theme === "light" ? WHITE : BLACK;
  const pixelBody = quantized(body);
  // CSS saturate() is applied to the DOM overlay only, not the WebGL body.
  const visible = (rgb: Rgb): Rgb => {
    if (!mutedOverlay) return rgb;
    const [r, g, b] = rgb;
    const gray = r * 0.213 + g * 0.715 + b * 0.072;
    return quantized(mix([gray, gray, gray], rgb, MUTED_CLIP_SATURATION));
  };
  const fitsBody = (text: Rgb) => {
    const rendered = visible(text);
    return contrast(rendered, body) >= MIN_CONTRAST && contrast(rendered, pixelBody) >= MIN_CONTRAST;
  };
  const toward = fitsBody(preferred) ? preferred : fitsBody(opposite) ? opposite : null;
  const startToward = (target: Rgb) => mix(track, target, target === BLACK ? 0.55 : 0.6);
  if (toward) {
    return { background: "transparent", color: css(untilContrast(startToward(toward), toward, fitsBody)) };
  }

  // On mid-luminance bodies even pure black and white both fall short of 5:1.
  // Keep the original body and use only the opposing glyph outline as the local backdrop.
  const text = untilContrast(startToward(preferred), preferred, rgb => contrast(visible(rgb), opposite) >= MIN_CONTRAST);
  return { background: "transparent", color: css(text), WebkitTextStrokeColor: css(opposite), WebkitTextStrokeWidth: "2px", paintOrder: "stroke fill" };
}
