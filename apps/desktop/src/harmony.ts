/**
 * Harmony helpers shared by the chord lane, the piano roll and chord tools.
 *
 * The data model and the authoritative note-conforming rules live in Rust
 * (`float-core::harmony`); this module only mirrors the pure, presentation-side
 * pieces (names, scale membership, lookups) and adds UI-side generators
 * (voicing chords into notes, detecting chords and keys from notes) whose
 * results are always committed through ordinary Commands.
 */
import type {
  ChordEvent,
  ChordQuality,
  ChordSymbol,
  Harmony,
  KeySignature,
  MidiNote,
  ScaleMode,
  Tension,
} from "./types";

export const TICKS_PER_QUARTER = 960_000;

export const SCALE_MODES: readonly ScaleMode[] = [
  "major",
  "natural_minor",
  "harmonic_minor",
  "melodic_minor",
  "dorian",
  "phrygian",
  "lydian",
  "mixolydian",
  "locrian",
  "major_pentatonic",
  "minor_pentatonic",
  "blues",
  "whole_tone",
  "chromatic",
];

const SCALE_INTERVALS: Record<ScaleMode, readonly number[]> = {
  major: [0, 2, 4, 5, 7, 9, 11],
  natural_minor: [0, 2, 3, 5, 7, 8, 10],
  harmonic_minor: [0, 2, 3, 5, 7, 8, 11],
  melodic_minor: [0, 2, 3, 5, 7, 9, 11],
  dorian: [0, 2, 3, 5, 7, 9, 10],
  phrygian: [0, 1, 3, 5, 7, 8, 10],
  lydian: [0, 2, 4, 6, 7, 9, 11],
  mixolydian: [0, 2, 4, 5, 7, 9, 10],
  locrian: [0, 1, 3, 5, 6, 8, 10],
  major_pentatonic: [0, 2, 4, 7, 9],
  minor_pentatonic: [0, 3, 5, 7, 10],
  blues: [0, 3, 5, 6, 7, 10],
  whole_tone: [0, 2, 4, 6, 8, 10],
  chromatic: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
};

const RELATIVE_MAJOR_OFFSET: Record<ScaleMode, number> = {
  major: 0,
  major_pentatonic: 0,
  whole_tone: 0,
  chromatic: 0,
  natural_minor: 3,
  harmonic_minor: 3,
  melodic_minor: 3,
  minor_pentatonic: 3,
  blues: 3,
  dorian: 10,
  phrygian: 8,
  lydian: 7,
  mixolydian: 5,
  locrian: 1,
};

/** Chord qualities in picker order: common triads, sevenths, then colour chords. */
export const CHORD_QUALITIES: readonly ChordQuality[] = [
  "major",
  "minor",
  "dominant7",
  "major7",
  "minor7",
  "half_diminished7",
  "diminished",
  "diminished7",
  "augmented",
  "sus2",
  "sus4",
  "dominant7_sus4",
  "major6",
  "minor6",
  "minor_major7",
  "augmented7",
  "power",
];

const QUALITY_INTERVALS: Record<ChordQuality, readonly number[]> = {
  major: [0, 4, 7],
  minor: [0, 3, 7],
  diminished: [0, 3, 6],
  augmented: [0, 4, 8],
  sus2: [0, 2, 7],
  sus4: [0, 5, 7],
  power: [0, 7],
  major6: [0, 4, 7, 9],
  minor6: [0, 3, 7, 9],
  dominant7: [0, 4, 7, 10],
  major7: [0, 4, 7, 11],
  minor7: [0, 3, 7, 10],
  minor_major7: [0, 3, 7, 11],
  half_diminished7: [0, 3, 6, 10],
  diminished7: [0, 3, 6, 9],
  augmented7: [0, 4, 8, 10],
  dominant7_sus4: [0, 5, 7, 10],
};

const QUALITY_SUFFIX: Record<ChordQuality, string> = {
  major: "",
  minor: "m",
  diminished: "dim",
  augmented: "aug",
  sus2: "sus2",
  sus4: "sus4",
  power: "5",
  major6: "6",
  minor6: "m6",
  dominant7: "7",
  major7: "maj7",
  minor7: "m7",
  minor_major7: "m(maj7)",
  half_diminished7: "m7b5",
  diminished7: "dim7",
  augmented7: "aug7",
  dominant7_sus4: "7sus4",
};

export const TENSIONS: readonly Tension[] = ["flat9", "nine", "sharp9", "eleven", "sharp11", "flat13", "thirteen"];

const TENSION_OFFSET: Record<Tension, number> = {
  flat9: 1,
  nine: 2,
  sharp9: 3,
  eleven: 5,
  sharp11: 6,
  flat13: 8,
  thirteen: 9,
};

export const TENSION_LABEL: Record<Tension, string> = {
  flat9: "b9",
  nine: "9",
  sharp9: "#9",
  eleven: "11",
  sharp11: "#11",
  flat13: "b13",
  thirteen: "13",
};

const SHARP_NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"] as const;
const FLAT_NAMES = ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"] as const;

const mod12 = (value: number) => ((value % 12) + 12) % 12;

export function pitchClassName(pitchClass: number, preferFlats = false): string {
  return (preferFlats ? FLAT_NAMES : SHARP_NAMES)[mod12(pitchClass)];
}

export function qualitySuffix(quality: ChordQuality): string {
  return QUALITY_SUFFIX[quality];
}

export function scaleIntervals(mode: ScaleMode): readonly number[] {
  return SCALE_INTERVALS[mode];
}

export function keyPitchClasses(key: Pick<KeySignature, "tonic" | "mode">): number[] {
  return SCALE_INTERVALS[key.mode].map(interval => mod12(key.tonic + interval));
}

export function keyContains(key: Pick<KeySignature, "tonic" | "mode">, pitchClass: number): boolean {
  return SCALE_INTERVALS[key.mode].includes(mod12(pitchClass - key.tonic));
}

export function keyPrefersFlats(key: Pick<KeySignature, "tonic" | "mode"> | null | undefined): boolean {
  if (!key) return false;
  const major = mod12(key.tonic + RELATIVE_MAJOR_OFFSET[key.mode]);
  return [5, 10, 3, 8, 1, 6].includes(major);
}

/** Distinct chord-tone and tension pitch classes, root first (slash bass excluded). */
export function chordPitchClasses(symbol: ChordSymbol): number[] {
  const classes: number[] = [];
  const offsets = [...QUALITY_INTERVALS[symbol.quality], ...(symbol.tensions ?? []).map(tension => TENSION_OFFSET[tension])];
  for (const offset of offsets) {
    const pitchClass = mod12(symbol.root + offset);
    if (!classes.includes(pitchClass)) classes.push(pitchClass);
  }
  return classes;
}

/**
 * Pitch classes for an upper-structure voicing of at most `max` voices. Tensions are kept:
 * when a chord has more tones than voices, the perfect fifth goes first, then the root
 * (the bass already plays it), as in common keyboard voicings.
 */
export function voicingPitchClasses(symbol: ChordSymbol, max = 5): number[] {
  let classes = chordPitchClasses(symbol);
  const fifth = mod12(symbol.root + 7);
  if (classes.length > max && classes.includes(fifth) && QUALITY_INTERVALS[symbol.quality].includes(7)) {
    classes = classes.filter(pitchClass => pitchClass !== fifth);
  }
  if (classes.length > max) classes = classes.filter(pitchClass => pitchClass !== symbol.root);
  return classes.slice(0, max);
}

export function chordBassPitchClass(symbol: ChordSymbol): number {
  return symbol.bass ?? symbol.root;
}

/** Lead-sheet name such as `Am7`, `G7(b9,13)` or `C/E`. */
export function chordName(symbol: ChordSymbol, preferFlats = false): string {
  let name = pitchClassName(symbol.root, preferFlats) + QUALITY_SUFFIX[symbol.quality];
  const tensions = [...(symbol.tensions ?? [])].sort((a, b) => TENSIONS.indexOf(a) - TENSIONS.indexOf(b));
  if (tensions.length) name += `(${tensions.map(tension => TENSION_LABEL[tension]).join(",")})`;
  if (symbol.bass !== undefined && symbol.bass !== null && symbol.bass !== symbol.root) {
    name += `/${pitchClassName(symbol.bass, preferFlats)}`;
  }
  return name;
}

export function emptyHarmony(): Harmony {
  return { key_signatures: [], chords: [] };
}

export function sortedKeys(harmony: Harmony | undefined): KeySignature[] {
  return [...(harmony?.key_signatures ?? [])].sort((a, b) => a.position - b.position);
}

export function sortedChords(harmony: Harmony | undefined): ChordEvent[] {
  return [...(harmony?.chords ?? [])].sort((a, b) => a.start - b.start);
}

/** Key in force at `tick`; the first key also applies before its own position. */
export function keyAt(harmony: Harmony | undefined, tick: number): KeySignature | null {
  const keys = sortedKeys(harmony);
  let found: KeySignature | null = null;
  for (const key of keys) if (key.position <= tick) found = key;
  return found ?? keys[0] ?? null;
}

export function chordAt(harmony: Harmony | undefined, tick: number): ChordEvent | null {
  return (harmony?.chords ?? []).find(chord => chord.start <= tick && tick < chord.start + chord.length) ?? null;
}

/** Whether `[start, start+length)` overlaps any chord except `ignoreId`. */
export function chordOverlaps(harmony: Harmony | undefined, start: number, length: number, ignoreId?: string): boolean {
  const end = start + length;
  return (harmony?.chords ?? []).some(chord => chord.id !== ignoreId && chord.start < end && start < chord.start + chord.length);
}

/** Largest free span starting at `start`, capped at `maxLength`, that does not hit the next chord. */
export function freeChordLength(harmony: Harmony | undefined, start: number, maxLength: number, ignoreId?: string): number {
  let limit = start + maxLength;
  for (const chord of harmony?.chords ?? []) {
    if (chord.id === ignoreId) continue;
    if (chord.start <= start && start < chord.start + chord.length) return 0;
    if (chord.start > start) limit = Math.min(limit, chord.start);
  }
  return Math.max(0, limit - start);
}

export interface VoicingOptions {
  /** Lowest allowed key for upper voices (default C3 = 48). */
  low?: number;
  /** Highest allowed key for upper voices (default C5 = 72). */
  high?: number;
  /** Add a bass note an octave or two below (default true). */
  bass?: boolean;
  velocity?: number;
}

/**
 * Close-position voicings with smooth voice leading: each chord picks the inversion,
 * inside the register, whose voices move least from the previous chord. Notes start at
 * each chord's absolute start, so callers subtract their clip origin.
 */
export function voiceChords(chords: ChordEvent[], options: VoicingOptions = {}): MidiNote[] {
  const low = options.low ?? 48;
  const high = options.high ?? 72;
  const velocity = options.velocity ?? 90;
  const notes: MidiNote[] = [];
  let previous: number[] | null = null;
  for (const chord of [...chords].sort((a, b) => a.start - b.start)) {
    const classes = voicingPitchClasses(chord.symbol, 4);
    const candidates = closeVoicings(classes, low, high);
    if (!candidates.length) continue;
    const center = (low + high) / 2;
    const chosen = candidates.reduce((best, candidate) => {
      const cost = previous ? voiceLeadingCost(previous, candidate) : Math.abs(mean(candidate) - center);
      const bestCost = previous ? voiceLeadingCost(previous, best) : Math.abs(mean(best) - center);
      return cost < bestCost ? candidate : best;
    });
    previous = chosen;
    for (const key of chosen) notes.push({ start: chord.start, len: chord.length, key, velocity, channel: 0 });
    if (options.bass ?? true) {
      const bassClass = chordBassPitchClass(chord.symbol);
      // Bass sits in E1..D#2 (28..39) and always below the voicing.
      let bassKey = 28 + mod12(bassClass - 4);
      while (bassKey + 12 < Math.min(...chosen) - 12) bassKey += 12;
      notes.push({ start: chord.start, len: chord.length, key: bassKey, velocity, channel: 0 });
    }
  }
  return notes;
}

function closeVoicings(classes: number[], low: number, high: number): number[][] {
  const voicings: number[][] = [];
  for (let inversion = 0; inversion < classes.length; inversion++) {
    const order = [...classes.slice(inversion), ...classes.slice(0, inversion)];
    for (let base = low; base <= high; base++) {
      if (mod12(base) !== order[0]) continue;
      const voicing = [base];
      for (const pitchClass of order.slice(1)) {
        let key = voicing[voicing.length - 1] + 1;
        while (mod12(key) !== pitchClass) key++;
        voicing.push(key);
      }
      if (voicing[voicing.length - 1] <= high) voicings.push(voicing);
    }
  }
  return voicings;
}

function voiceLeadingCost(from: number[], to: number[]): number {
  // Sum, over target voices, of the distance to the closest previous voice, plus a small
  // register-drift term so long progressions do not creep upward or downward.
  const nearest = to.reduce((sum, key) => sum + Math.min(...from.map(other => Math.abs(other - key))), 0);
  return nearest + Math.abs(mean(to) - mean(from)) * 0.5;
}

function mean(values: number[]): number {
  return values.reduce((sum, value) => sum + value, 0) / values.length;
}

/** Note on the absolute project timeline (ticks), used by detection helpers. */
export interface TimelineNote {
  start: number;
  len: number;
  key: number;
}

const DETECT_QUALITIES: readonly ChordQuality[] = [
  "major", "minor", "dominant7", "major7", "minor7", "half_diminished7", "diminished", "diminished7",
  "augmented", "sus4", "sus2", "major6", "minor6",
];

/**
 * Best chord symbol for a weighted pitch-class profile (`weights[pc]`, e.g. summed
 * durations). `bassClass` biases the root and enables slash chords. Returns null when
 * the profile is empty or too ambiguous.
 */
export function detectChord(weights: number[], bassClass: number | null = null): ChordSymbol | null {
  const total = weights.reduce((sum, value) => sum + value, 0);
  if (total <= 0) return null;
  let best: { symbol: ChordSymbol; score: number } | null = null;
  for (let root = 0; root < 12; root++) {
    for (const quality of DETECT_QUALITIES) {
      const tones = QUALITY_INTERVALS[quality].map(offset => mod12(root + offset));
      let covered = 0;
      for (const tone of tones) covered += weights[tone];
      const outside = total - covered;
      const missing = tones.filter(tone => weights[tone] <= 0).length;
      // Reward explained weight; punish unexplained weight and absent chord tones; prefer
      // simpler chords on ties (triads before sevenths).
      let score = covered / total - (outside / total) * 1.2 - missing * 0.25 - (tones.length - 3) * 0.04;
      if (bassClass !== null && bassClass === root) score += 0.15;
      if (!best || score > best.score + 1e-9) best = { symbol: { root, quality }, score };
    }
  }
  if (!best || best.score < 0.2) return null;
  const symbol = best.symbol;
  if (bassClass !== null && bassClass !== symbol.root && chordPitchClasses(symbol).includes(bassClass)) {
    return { ...symbol, bass: bassClass };
  }
  return symbol;
}

/**
 * Detects a chord progression from notes, one candidate per segment (default one bar of
 * 4/4), merging consecutive identical chords. Returned events have fresh IDs and lie in
 * `[rangeStart, rangeEnd)`.
 */
export function detectChordProgression(
  notes: TimelineNote[],
  rangeStart: number,
  rangeEnd: number,
  segment = 4 * TICKS_PER_QUARTER,
  makeId: () => string = () => crypto.randomUUID(),
): ChordEvent[] {
  const result: ChordEvent[] = [];
  for (let start = rangeStart; start < rangeEnd; start += segment) {
    const end = Math.min(rangeEnd, start + segment);
    const weights = new Array<number>(12).fill(0);
    let bass: { key: number; weight: number } | null = null;
    for (const note of notes) {
      const overlap = Math.min(end, note.start + note.len) - Math.max(start, note.start);
      if (overlap <= 0) continue;
      weights[mod12(note.key)] += overlap;
      if (!bass || note.key < bass.key) bass = { key: note.key, weight: overlap };
    }
    const symbol = detectChord(weights, bass ? mod12(bass.key) : null);
    if (!symbol) continue;
    const last = result[result.length - 1];
    if (last && last.start + last.length === start && sameSymbol(last.symbol, symbol)) {
      last.length += end - start;
    } else {
      result.push({ id: makeId(), start, length: end - start, symbol });
    }
  }
  return result;
}

function sameSymbol(a: ChordSymbol, b: ChordSymbol): boolean {
  return a.root === b.root && a.quality === b.quality && (a.bass ?? null) === (b.bass ?? null)
    && JSON.stringify(a.tensions ?? []) === JSON.stringify(b.tensions ?? []);
}

// Krumhansl–Kessler key profiles.
const MAJOR_PROFILE = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR_PROFILE = [6.33, 2.68, 3.52, 5.38, 2.6, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

/** Estimates a major or natural-minor key from duration-weighted pitch classes. */
export function detectKey(notes: TimelineNote[]): Pick<KeySignature, "tonic" | "mode"> | null {
  const weights = new Array<number>(12).fill(0);
  for (const note of notes) weights[mod12(note.key)] += Math.max(0, note.len);
  if (weights.every(weight => weight === 0)) return null;
  let best: { tonic: number; mode: ScaleMode; score: number } | null = null;
  for (let tonic = 0; tonic < 12; tonic++) {
    for (const [mode, profile] of [["major", MAJOR_PROFILE], ["natural_minor", MINOR_PROFILE]] as const) {
      const rotated = profile.map((_, index) => profile[mod12(index - tonic)]);
      const score = correlation(weights, rotated);
      if (!best || score > best.score) best = { tonic, mode, score };
    }
  }
  return best ? { tonic: best.tonic, mode: best.mode } : null;
}

function correlation(a: number[], b: number[]): number {
  const meanA = mean(a);
  const meanB = mean(b);
  let numerator = 0;
  let denomA = 0;
  let denomB = 0;
  for (let index = 0; index < a.length; index++) {
    numerator += (a[index] - meanA) * (b[index] - meanB);
    denomA += (a[index] - meanA) ** 2;
    denomB += (b[index] - meanB) ** 2;
  }
  return denomA && denomB ? numerator / Math.sqrt(denomA * denomB) : 0;
}

/** Diatonic seventh chords of a key, for one-click progression building. */
export function diatonicChords(key: Pick<KeySignature, "tonic" | "mode">, sevenths = false): ChordSymbol[] {
  const scale = SCALE_INTERVALS[key.mode];
  if (scale.length !== 7) return [];
  const symbols: ChordSymbol[] = [];
  for (let degree = 0; degree < 7; degree++) {
    const pick = (step: number) => mod12(scale[(degree + step) % 7] - scale[degree]);
    const third = pick(2);
    const fifth = pick(4);
    const seventh = pick(6);
    let quality: ChordQuality;
    if (third === 4 && fifth === 7) quality = sevenths ? (seventh === 11 ? "major7" : "dominant7") : "major";
    else if (third === 3 && fifth === 7) quality = sevenths ? (seventh === 10 ? "minor7" : "minor_major7") : "minor";
    else if (third === 3 && fifth === 6) quality = sevenths ? (seventh === 10 ? "half_diminished7" : "diminished7") : "diminished";
    else quality = sevenths ? "augmented7" : "augmented";
    symbols.push({ root: mod12(key.tonic + scale[degree]), quality });
  }
  return symbols;
}
