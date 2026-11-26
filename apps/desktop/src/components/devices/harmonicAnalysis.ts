export interface HarmonicReading {
  note: number;
  levels: (number | null)[];
}

/** Estimate a dominant pitch from actual FFT peaks, not MIDI input or a preset pattern. */
export function estimateHarmonics(binHz: number, bins: readonly number[]): HarmonicReading | null {
  if (!(binHz > 0)) return null;
  const peaks: { bin: number; db: number }[] = [];
  for (let i = 2; i + 1 < bins.length; i++) {
    const [left, mid, right] = [bins[i - 1], bins[i], bins[i + 1]];
    if (mid < -85 || mid < left || mid <= right) continue;
    const curvature = left - 2 * mid + right;
    const offset = curvature === 0 ? 0 : 0.5 * (left - right) / curvature;
    peaks.push({ bin: i + offset, db: mid - 0.25 * (left - right) * offset });
  }
  const loudest = peaks.reduce((max, peak) => Math.max(max, peak.db), -Infinity);
  let best: { note: number; levels: (number | null)[]; score: number } | null = null;
  for (const fundamental of peaks) {
    if (fundamental.db < loudest - 28 || fundamental.bin * binHz > 4200) continue;
    const levels = Array.from({ length: 8 }, (_, i) => {
      const expected = (i + 1) * fundamental.bin;
      if (expected >= bins.length) return null;
      const tolerance = Math.min(fundamental.bin * .35, Math.max(1, expected * .015));
      const peak = peaks.reduce<typeof fundamental | undefined>((strongest, candidate) =>
        Math.abs(candidate.bin - expected) <= tolerance && (!strongest || candidate.db > strongest.db) ? candidate : strongest, undefined);
      return peak?.db ?? -120;
    });
    // Prefer a plausible lower fundamental with multiple matching partials over
    // a stronger upper partial in isolation. These are estimates for polyphony.
    const score = levels.reduce<number>((sum, db, i) => sum + (db === null ? 0 : 10 ** ((db - loudest) / 20) / (1 + i * .15)), 0);
    if (!best || score > best.score) best = { note: Math.round(69 + 12 * Math.log2(fundamental.bin * binHz / 440)), levels, score };
  }
  return best ? { note: best.note, levels: best.levels } : null;
}
