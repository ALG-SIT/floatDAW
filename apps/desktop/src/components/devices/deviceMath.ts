/**
 * Display math for the built-in device editors.
 *
 * Every curve here mirrors the processor in `float-dsp` / `float-plugin` so the
 * picture a user shapes is the sound they hear. None of it runs on the audio path.
 */

export const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

/** Position 0..1 of `value` on a logarithmic axis. */
export function logPosition(value: number, min: number, max: number): number {
  return clamp(Math.log(Math.max(value, min) / min) / Math.log(max / min), 0, 1);
}

/** Inverse of {@link logPosition}. */
export function logValue(position: number, min: number, max: number): number {
  return min * (max / min) ** clamp(position, 0, 1);
}

export function linPosition(value: number, min: number, max: number): number {
  return max === min ? 0 : clamp((value - min) / (max - min), 0, 1);
}

export function linValue(position: number, min: number, max: number): number {
  return min + clamp(position, 0, 1) * (max - min);
}

export const dbToGain = (db: number) => 10 ** (db / 20);
export const gainToDb = (gain: number) => (gain <= 0 ? -120 : 20 * Math.log10(gain));

// ---------------------------------------------------------------------------
// Formatting

export function formatHz(hz: number): string {
  if (hz >= 10_000) return `${(hz / 1000).toFixed(1)} kHz`;
  if (hz >= 1000) return `${(hz / 1000).toFixed(2)} kHz`;
  return `${Math.round(hz)} Hz`;
}

export function formatMs(ms: number): string {
  if (ms >= 1000) return `${(ms / 1000).toFixed(2)} s`;
  if (ms >= 100) return `${Math.round(ms)} ms`;
  if (ms >= 10) return `${ms.toFixed(1)} ms`;
  return `${ms.toFixed(2)} ms`;
}

export function formatDb(db: number, signed = true): string {
  const rounded = Math.abs(db) < 0.05 ? 0 : db;
  return `${signed && rounded > 0 ? "+" : ""}${rounded.toFixed(1)} dB`;
}

export const formatRatio = (ratio: number) => `${ratio >= 10 ? ratio.toFixed(0) : ratio.toFixed(1)}:1`;
export const formatPercent = (value: number) => `${Math.round(value * 100)}%`;

// ---------------------------------------------------------------------------
// Three-band EQ (float-plugin `RtThreeBandEq`)

/** Fixed low/mid split of the built-in EQ. */
export const EQ_LOW_SPLIT_HZ = 180;
export const EQ_GAIN_RANGE_DB = 18;
export const EQ_MID_SPLIT_MIN_HZ = 120;
export const EQ_MID_SPLIT_MAX_HZ = 8000;
export const ANALYZER_MIN_HZ = 20;
export const ANALYZER_MAX_HZ = 20_000;

export interface EqSettings {
  lowGainDb: number;
  midGainDb: number;
  midFrequencyHz: number;
  highGainDb: number;
}

type Complex = [number, number];

/** One-pole low-pass `y = (1-a)x + a·y[n-1]` evaluated at normalized angle `omega`. */
function onePole(frequencyHz: number, omega: number, sampleRate: number): Complex {
  const a = Math.exp((-2 * Math.PI * frequencyHz) / sampleRate);
  // H = (1-a) / (1 - a·e^{-jω})
  const denRe = 1 - a * Math.cos(omega);
  const denIm = a * Math.sin(omega);
  const denMag = denRe * denRe + denIm * denIm;
  return [((1 - a) * denRe) / denMag, (-(1 - a) * denIm) / denMag];
}

/**
 * Exact magnitude response of the crossover EQ at `frequencyHz`.
 * low = LP(180), mid = LP(split) − LP(180), high = 1 − LP(split).
 */
export function eqResponseDb(frequencyHz: number, settings: EqSettings, sampleRate = 48_000): number {
  const omega = (2 * Math.PI * Math.min(frequencyHz, sampleRate * 0.499)) / sampleRate;
  const low = onePole(EQ_LOW_SPLIT_HZ, omega, sampleRate);
  const below = onePole(settings.midFrequencyHz, omega, sampleRate);
  const gl = dbToGain(settings.lowGainDb);
  const gm = dbToGain(settings.midGainDb);
  const gh = dbToGain(settings.highGainDb);
  const re = low[0] * gl + (below[0] - low[0]) * gm + (1 - below[0]) * gh;
  const im = low[1] * gl + (below[1] - low[1]) * gm + -below[1] * gh;
  return gainToDb(Math.hypot(re, im));
}

/** Geometric centre of each band, where the drag handles sit on the frequency axis. */
export function eqBandCentres(midFrequencyHz: number): { low: number; mid: number; high: number } {
  return {
    low: Math.sqrt(ANALYZER_MIN_HZ * 2 * EQ_LOW_SPLIT_HZ),
    mid: Math.sqrt(EQ_LOW_SPLIT_HZ * Math.max(midFrequencyHz, EQ_LOW_SPLIT_HZ)),
    high: Math.sqrt(Math.max(midFrequencyHz, EQ_LOW_SPLIT_HZ) * ANALYZER_MAX_HZ),
  };
}

/**
 * Samples an FFT magnitude array onto `columns` log-spaced display columns,
 * taking the loudest bin inside each column so narrow peaks stay visible.
 */
export function spectrumColumns(magnitudesDb: readonly number[], binHz: number, columns: number): number[] {
  const out: number[] = new Array(columns);
  const lastBin = magnitudesDb.length - 1;
  for (let column = 0; column < columns; column += 1) {
    const f0 = logValue(column / columns, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ);
    const f1 = logValue((column + 1) / columns, ANALYZER_MIN_HZ, ANALYZER_MAX_HZ);
    const b0 = f0 / binHz;
    const b1 = f1 / binHz;
    if (Math.floor(b1) <= Math.floor(b0)) {
      // Column narrower than a bin: interpolate between neighbours.
      const centre = (b0 + b1) / 2;
      const lo = Math.min(lastBin, Math.floor(centre));
      const hi = Math.min(lastBin, lo + 1);
      const t = centre - lo;
      out[column] = (magnitudesDb[lo] ?? -120) * (1 - t) + (magnitudesDb[hi] ?? -120) * t;
    } else {
      let peak = -120;
      for (let bin = Math.ceil(b0); bin <= Math.min(lastBin, Math.floor(b1)); bin += 1) {
        peak = Math.max(peak, magnitudesDb[bin] ?? -120);
      }
      out[column] = peak;
    }
  }
  return out;
}

// ---------------------------------------------------------------------------
// Dynamics

/** Static curve of the hard-knee feed-forward compressor, including makeup. */
export function compressorOutputDb(inputDb: number, thresholdDb: number, ratio: number, makeupDb = 0): number {
  const compressed = inputDb > thresholdDb ? thresholdDb + (inputDb - thresholdDb) / ratio : inputDb;
  return compressed + makeupDb;
}

/** Gain reduction the static curve applies at `inputDb` (positive dB). */
export function compressorReductionDb(inputDb: number, thresholdDb: number, ratio: number): number {
  return inputDb - compressorOutputDb(inputDb, thresholdDb, ratio);
}

/** The gate closes this far below its opening threshold (float-dsp `NoiseGate`). */
export const GATE_HYSTERESIS_DB = 3;

// ---------------------------------------------------------------------------
// Saturator (float-dsp `Saturator`, oversampling ignored for the static curve)

export function saturatorTransfer(input: number, driveDb: number, trimDb: number, mix: number): number {
  const amount = driveDb / 36;
  const drive = dbToGain(driveDb);
  const saturated = Math.tanh(input * drive) / Math.tanh(Math.max(drive, 1));
  const shaped = input * (1 - amount) + saturated * amount;
  const wet = (driveDb <= Number.EPSILON ? input : shaped) * dbToGain(trimDb);
  return input * (1 - mix) + wet * mix;
}

// ---------------------------------------------------------------------------
// Delay (float-dsp `StereoDelay`)

/** Note lengths selectable by `division`, in quarter notes, in index order. */
export const DELAY_DIVISIONS: readonly { quarters: number; label: string }[] = [
  { quarters: 1 / 6, label: "1/16T" },
  { quarters: 0.25, label: "1/16" },
  { quarters: 0.375, label: "1/16." },
  { quarters: 1 / 3, label: "1/8T" },
  { quarters: 0.5, label: "1/8" },
  { quarters: 0.75, label: "1/8." },
  { quarters: 2 / 3, label: "1/4T" },
  { quarters: 1, label: "1/4" },
  { quarters: 1.5, label: "1/4." },
  { quarters: 2, label: "1/2" },
  { quarters: 3, label: "1/2." },
  { quarters: 4, label: "1" },
];

export interface EchoTap {
  /** Repeat number starting at 1. */
  index: number;
  /** Linear level relative to the dry signal's wet send. */
  gain: number;
  /** Stereo side the repeat is heard on; `both` without ping-pong. */
  side: "left" | "right" | "both";
  /** Fraction of high frequencies surviving the damping filter so far (0..1). */
  brightness: number;
}

/** Repeats above -60 dB (capped), for the echo diagram. */
export function delayTaps(feedback: number, pingPong: boolean, dampingHz: number, maxTaps = 12): EchoTap[] {
  const taps: EchoTap[] = [];
  // Energy the one-pole damping keeps near 6 kHz per trip, as a visual cue for darkening.
  const perTrip = clamp(dampingHz / (dampingHz + 6000), 0, 1);
  let gain = 1;
  for (let index = 1; index <= maxTaps && gain > 0.001; index += 1) {
    taps.push({
      index,
      gain,
      side: pingPong ? (index % 2 === 1 ? "left" : "right") : "both",
      brightness: perTrip ** (index - 1),
    });
    gain *= feedback;
  }
  return taps;
}

// ---------------------------------------------------------------------------
// Reverb (float-dsp Freeverb `Reverb`)

/** Mean comb loop length of the Freeverb network, in seconds (rate independent). */
const REVERB_MEAN_COMB_SECONDS = (1116 + 1188 + 1277 + 1356 + 1422 + 1491 + 1557 + 1617) / 8 / 44_100;

export const reverbFeedback = (roomSize: number) => 0.72 + clamp(roomSize, 0, 1) * 0.25;

/**
 * Approximate RT60 for low and high frequencies. The high estimate applies the
 * comb loop's damping low-pass at 8 kHz for a 48 kHz project.
 */
export function reverbDecaySeconds(roomSize: number, damping: number): { low: number; high: number } {
  const feedback = reverbFeedback(roomSize);
  const d = clamp(damping, 0, 1) * 0.75;
  const omega = (2 * Math.PI * 8000) / 48_000;
  // Loop filter y = (1-d)x + d·y[n-1]
  const lp = (1 - d) / Math.hypot(1 - d * Math.cos(omega), d * Math.sin(omega));
  const rt60 = (loopGain: number) =>
    loopGain >= 1 ? Infinity : (3 * REVERB_MEAN_COMB_SECONDS) / -Math.log10(Math.max(loopGain, 1e-6));
  return { low: rt60(feedback), high: rt60(feedback * lp) };
}

// ---------------------------------------------------------------------------
// Synth (float-dsp `PolySynth` TPT state-variable low-pass)

/** Low-pass magnitude of the synth filter at `frequencyHz`, in dB. */
export function synthFilterDb(frequencyHz: number, cutoffHz: number, resonance: number): number {
  const k = clamp(2 - 1.9 * resonance, 0.1, 2);
  const w = frequencyHz / Math.max(cutoffHz, 1);
  const magnitude = 1 / Math.hypot(1 - w * w, k * w);
  return gainToDb(magnitude);
}

/** Envelope times are drawn on a compressed axis so 1 ms and 5 s both stay grabbable. */
export const ENVELOPE_TIME_CURVE = 0.35;
export const envelopeWidth = (ms: number, maxMs: number) => (clamp(ms, 0, maxMs) / maxMs) ** ENVELOPE_TIME_CURVE;
export const envelopeMs = (width: number, maxMs: number) => clamp(width, 0, 1) ** (1 / ENVELOPE_TIME_CURVE) * maxMs;

// ---------------------------------------------------------------------------
// Sampler (float-dsp `Sampler`)

const NOTE_NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/**
 * MIDI note number as a note name, where 60 is C4.
 *
 * The piano roll spells notes the same way; this copy keeps the device editors
 * from depending on the arrangement view.
 */
export function noteName(note: number): string {
  const key = clamp(Math.round(note), 0, 127);
  return `${NOTE_NAMES[key % 12]}${Math.floor(key / 12) - 1}`;
}

/** Whether a MIDI note is drawn as a black key. */
export const isBlackKey = (note: number) => [1, 3, 6, 8, 10].includes(((note % 12) + 12) % 12);

/** One sampler zone as the key map sees it. */
export interface SamplerZoneMapping {
  /** A zone with no sample answers nothing: the sampler has no voice of its own. */
  hasSample: boolean;
  rootNote: number;
  lowNote: number;
  highNote: number;
}

/**
 * Index of the zone that sounds `note`, or null when no zone covers it.
 *
 * Mirrors `Sampler::zone_for_note`: among the zones whose key range contains
 * the note, the nearest root wins, and a tie goes to the lower zone.
 */
export function samplerZoneForNote(zones: readonly SamplerZoneMapping[], note: number): number | null {
  let best: number | null = null;
  let bestDistance = Number.POSITIVE_INFINITY;
  zones.forEach((zone, index) => {
    if (!zone.hasSample || note < zone.lowNote || note > zone.highNote) return;
    const distance = Math.abs(zone.rootNote - note);
    if (distance < bestDistance) {
      best = index;
      bestDistance = distance;
    }
  });
  return best;
}
