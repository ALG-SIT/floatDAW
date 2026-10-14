import { describe, expect, it } from "vitest";
import {
  DELAY_DIVISIONS,
  isBlackKey,
  noteName,
  samplerZoneForNote,
  type SamplerZoneMapping,
  EQ_HIGH_SHELF_HZ,
  EQ_LOW_SHELF_HZ,
  EQ_MID_FREQUENCY_MAX_HZ,
  EQ_MID_FREQUENCY_MIN_HZ,
  compressorOutputDb,
  compressorReductionDb,
  delayTaps,
  envelopeMs,
  envelopeWidth,
  eqResponseDb,
  eqBandCentres,
  formatDb,
  formatHz,
  formatMs,
  formatRatio,
  logPosition,
  logValue,
  reverbDecaySeconds,
  saturatorTransfer,
  spectrumColumns,
  synthFilterDb,
} from "./deviceMath";

const flat = { lowGainDb: 0, midGainDb: 0, midFrequencyHz: 1000, highGainDb: 0 };

type Biquad = { b0: number; b1: number; b2: number; a1: number; a2: number };
type Complex = [number, number];

function response(coefficients: Biquad, frequencyHz: number, sampleRate: number): Complex {
  const w = (2 * Math.PI * frequencyHz) / sampleRate;
  const z1: Complex = [Math.cos(w), -Math.sin(w)];
  const z2: Complex = [Math.cos(2 * w), -Math.sin(2 * w)];
  const add = (a: Complex, b: Complex): Complex => [a[0] + b[0], a[1] + b[1]];
  const scale = (a: Complex, amount: number): Complex => [a[0] * amount, a[1] * amount];
  const multiply = (a: Complex, b: Complex): Complex => [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]];
  const numerator = add(add([coefficients.b0, 0], scale(z1, coefficients.b1)), scale(z2, coefficients.b2));
  const denominator = add(add([1, 0], scale(z1, coefficients.a1)), scale(z2, coefficients.a2));
  const denominatorSquared = denominator[0] ** 2 + denominator[1] ** 2;
  return [
    (numerator[0] * denominator[0] + numerator[1] * denominator[1]) / denominatorSquared,
    (numerator[1] * denominator[0] - numerator[0] * denominator[1]) / denominatorSquared,
  ];
}

function normalize(b0: number, b1: number, b2: number, a0: number, a1: number, a2: number): Biquad {
  return { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 };
}

function rbjShelf(frequencyHz: number, gainDb: number, sampleRate: number, low: boolean): Biquad {
  const f = Math.min(frequencyHz, sampleRate * 0.45);
  const w = (2 * Math.PI * f) / sampleRate;
  const c = Math.cos(w);
  const alpha = (Math.sin(w) * Math.SQRT2) / 2;
  const A = 10 ** (gainDb / 40);
  const beta = 2 * Math.sqrt(A) * alpha;
  return low
    ? normalize(
      A * ((A + 1) - (A - 1) * c + beta),
      2 * A * ((A - 1) - (A + 1) * c),
      A * ((A + 1) - (A - 1) * c - beta),
      (A + 1) + (A - 1) * c + beta,
      -2 * ((A - 1) + (A + 1) * c),
      (A + 1) + (A - 1) * c - beta,
    )
    : normalize(
      A * ((A + 1) + (A - 1) * c + beta),
      -2 * A * ((A - 1) + (A + 1) * c),
      A * ((A + 1) + (A - 1) * c - beta),
      (A + 1) - (A - 1) * c + beta,
      2 * ((A - 1) - (A + 1) * c),
      (A + 1) - (A - 1) * c - beta,
    );
}

function rbjPeak(frequencyHz: number, gainDb: number, sampleRate: number): Biquad {
  const f = Math.max(0.001, Math.min(frequencyHz, sampleRate * 0.45));
  const w = (2 * Math.PI * f) / sampleRate;
  const alpha = Math.sin(w) / 2;
  const A = 10 ** (gainDb / 40);
  return normalize(1 + alpha * A, -2 * Math.cos(w), 1 - alpha * A,
    1 + alpha / A, -2 * Math.cos(w), 1 - alpha / A);
}

function referenceEqDb(frequencyHz: number, settings: typeof flat, sampleRate: number): number {
  const filters = [
    rbjShelf(180, settings.lowGainDb, sampleRate, true),
    rbjPeak(settings.midFrequencyHz, settings.midGainDb, sampleRate),
    rbjShelf(8000, settings.highGainDb, sampleRate, false),
  ];
  const result = filters.map((filter) => response(filter, frequencyHz, sampleRate))
    .reduce<Complex>((total, section) => [total[0] * section[0] - total[1] * section[1], total[0] * section[1] + total[1] * section[0]], [1, 0]);
  return 20 * Math.log10(Math.hypot(result[0], result[1]));
}

describe("deviceMath", () => {
  it("maps log axes both ways", () => {
    expect(logPosition(20, 20, 20000)).toBe(0);
    expect(logPosition(20000, 20, 20000)).toBe(1);
    expect(logValue(logPosition(632, 20, 20000), 20, 20000)).toBeCloseTo(632, 6);
  });

  it("matches the complex RBJ coefficient response across flat, boosted, cut, and sample-rate bounds", () => {
    for (const sampleRate of [32_000, 44_100, 48_000, 192_000]) {
      for (const hz of [20, 120, 180, 1000, 8000, 20_000]) {
        expect(eqResponseDb(hz, flat, sampleRate)).toBeCloseTo(0, 6);
      }
    }
    const cases = [
      { settings: { lowGainDb: 18, midGainDb: 12, midFrequencyHz: 120, highGainDb: -18 }, rate: 32_000 },
      { settings: { lowGainDb: -18, midGainDb: -12, midFrequencyHz: 8000, highGainDb: 18 }, rate: 44_100 },
      { settings: { lowGainDb: 6, midGainDb: -18, midFrequencyHz: 2400, highGainDb: 12 }, rate: 192_000 },
    ];
    for (const { settings, rate } of cases) {
      for (const hz of [20, 120, 180, settings.midFrequencyHz, 8000, Math.min(20_000, rate * 0.499)]) {
        expect(eqResponseDb(hz, settings, rate)).toBeCloseTo(referenceEqDb(hz, settings, rate), 9);
      }
    }
    expect(EQ_LOW_SHELF_HZ).toBe(180);
    expect(EQ_HIGH_SHELF_HZ).toBe(8000);
    expect(EQ_MID_FREQUENCY_MIN_HZ).toBe(120);
    expect(EQ_MID_FREQUENCY_MAX_HZ).toBe(8000);
    expect(eqBandCentres(2000)).toEqual({ low: 180, mid: 2000, high: 8000 });
    expect(eqBandCentres(2000, 16_000).high).toBe(7200);
  });

  it("follows the hard-knee compressor law", () => {
    expect(compressorOutputDb(-30, -18, 4)).toBe(-30);
    expect(compressorOutputDb(-6, -18, 4)).toBe(-15);
    expect(compressorOutputDb(-6, -18, 4, 3)).toBe(-12);
    expect(compressorReductionDb(-6, -18, 4)).toBe(9);
  });

  it("keeps the saturator transparent at zero drive and rounds peaks when driven", () => {
    expect(saturatorTransfer(0.8, 0, 0, 1)).toBeCloseTo(0.8, 9);
    const driven = saturatorTransfer(1, 24, 0, 1);
    expect(driven).toBeLessThan(1.05);
    expect(saturatorTransfer(0.2, 24, 0, 1) / 0.2).toBeGreaterThan(driven);
    expect(saturatorTransfer(0.5, 24, 0, 0)).toBeCloseTo(0.5, 9);
  });

  it("lists echo repeats that decay, alternate for ping-pong and darken", () => {
    const taps = delayTaps(0.5, true, 4000, 12);
    expect(taps[0]).toMatchObject({ index: 1, gain: 1, side: "left" });
    expect(taps[1]).toMatchObject({ index: 2, gain: 0.5, side: "right" });
    expect(taps.at(-1)!.gain).toBeGreaterThan(0.001);
    expect(taps[3].brightness).toBeLessThan(taps[1].brightness);
    expect(delayTaps(0, false, 8000)).toHaveLength(1);
    expect(delayTaps(0.9, false, 8000, 5).every((tap) => tap.side === "both")).toBe(true);
    expect(DELAY_DIVISIONS).toHaveLength(12);
    expect(DELAY_DIVISIONS[7]).toEqual({ quarters: 1, label: "1/4" });
  });

  it("estimates longer reverb tails for bigger rooms and shorter highs with damping", () => {
    const small = reverbDecaySeconds(0, 0.5);
    const large = reverbDecaySeconds(1, 0.5);
    expect(large.low).toBeGreaterThan(small.low * 5);
    expect(reverbDecaySeconds(0.6, 1).high).toBeLessThan(reverbDecaySeconds(0.6, 0).high);
    expect(reverbDecaySeconds(0.6, 0).high).toBeCloseTo(reverbDecaySeconds(0.6, 0).low, 6);
  });

  it("peaks the synth filter at its cutoff according to resonance", () => {
    expect(synthFilterDb(1000, 1000, 0)).toBeCloseTo(-6.02, 1);
    expect(synthFilterDb(1000, 1000, 1)).toBeGreaterThan(19);
    expect(synthFilterDb(10000, 1000, 0)).toBeLessThan(-35);
  });

  it("keeps envelope axes invertible", () => {
    for (const ms of [0.1, 10, 350, 5000]) {
      expect(envelopeMs(envelopeWidth(ms, 5000), 5000)).toBeCloseTo(ms, 6);
    }
  });

  it("reduces FFT bins to log columns without losing narrow peaks", () => {
    const bins = new Array(1024).fill(-90);
    bins[100] = -10;
    const columns = spectrumColumns(bins, 23.4375, 64);
    expect(columns).toHaveLength(64);
    expect(Math.max(...columns)).toBeCloseTo(-10, 6);
  });

  it("formats readouts compactly", () => {
    expect(formatHz(950)).toBe("950 Hz");
    expect(formatHz(1500)).toBe("1.50 kHz");
    expect(formatMs(2500)).toBe("2.50 s");
    expect(formatMs(3.25)).toBe("3.25 ms");
    expect(formatDb(3)).toBe("+3.0 dB");
    expect(formatDb(-0.01)).toBe("0.0 dB");
    expect(formatRatio(4)).toBe("4.0:1");
  });
  it("spells MIDI notes the way the piano roll does", () => {
    expect(noteName(60)).toBe("C4");
    expect(noteName(21)).toBe("A0");
    expect(noteName(108)).toBe("C8");
    expect(noteName(61)).toBe("C#4");
    expect(isBlackKey(61)).toBe(true);
    expect(isBlackKey(60)).toBe(false);
  });

  it("gives a note to the zone with the nearest root, breaking ties downwards", () => {
    const zone = (rootNote: number, extra: Partial<SamplerZoneMapping> = {}): SamplerZoneMapping => ({
      hasSample: true,
      rootNote,
      lowNote: 0,
      highNote: 127,
      ...extra,
    });
    const zones = [zone(48), zone(72)];
    expect(samplerZoneForNote(zones, 50)).toBe(0);
    expect(samplerZoneForNote(zones, 70)).toBe(1);
    // Exactly between the two roots: the lower zone wins, every time.
    expect(samplerZoneForNote(zones, 60)).toBe(0);

    // A key range shuts a zone out even when its root is nearest.
    expect(samplerZoneForNote([zone(48, { highNote: 55 }), zone(72)], 60)).toBe(1);
    // An empty zone answers nothing: the sampler has no voice of its own.
    expect(samplerZoneForNote([{ ...zone(60), hasSample: false }], 60)).toBeNull();
    expect(samplerZoneForNote([], 60)).toBeNull();
  });
});
