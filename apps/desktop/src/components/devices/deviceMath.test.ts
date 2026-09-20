import { describe, expect, it } from "vitest";
import {
  DELAY_DIVISIONS,
  isBlackKey,
  noteName,
  samplerZoneForNote,
  type SamplerZoneMapping,
  EQ_LOW_SPLIT_HZ,
  compressorOutputDb,
  compressorReductionDb,
  delayTaps,
  envelopeMs,
  envelopeWidth,
  eqResponseDb,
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

describe("deviceMath", () => {
  it("maps log axes both ways", () => {
    expect(logPosition(20, 20, 20000)).toBe(0);
    expect(logPosition(20000, 20, 20000)).toBe(1);
    expect(logValue(logPosition(632, 20, 20000), 20, 20000)).toBeCloseTo(632, 6);
  });

  it("draws the crossover EQ as the processor sums its bands", () => {
    // Equal band gains reconstruct the input exactly: low + (below - low) + (1 - below) = 1.
    for (const hz of [20, 180, 1000, 8000, 20000]) {
      expect(eqResponseDb(hz, flat)).toBeCloseTo(0, 6);
      expect(eqResponseDb(hz, { lowGainDb: 6, midGainDb: 6, midFrequencyHz: 2500, highGainDb: 6 })).toBeCloseTo(6, 6);
    }
    const lowCut = { ...flat, lowGainDb: -18 };
    expect(eqResponseDb(20, lowCut)).toBeLessThan(-14);
    expect(eqResponseDb(10000, lowCut)).toBeGreaterThan(-1);
    const highBoost = { ...flat, highGainDb: 12, midFrequencyHz: 2000 };
    expect(eqResponseDb(16000, highBoost)).toBeGreaterThan(10);
    expect(eqResponseDb(60, highBoost)).toBeLessThan(1);
    expect(EQ_LOW_SPLIT_HZ).toBe(180);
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
