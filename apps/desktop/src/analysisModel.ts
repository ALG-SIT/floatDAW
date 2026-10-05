import type { ProjectAnalysisResult } from "./types";

/** Severity used to colour guidance rows with theme tokens. */
export type Severity = "ok" | "info" | "warn" | "danger";

/** A loudness delivery target the producer can compare the mix against. */
export interface LoudnessTarget {
  id: "streaming" | "apple" | "club";
  lufs: number;
}

export const LOUDNESS_TARGETS: readonly LoudnessTarget[] = [
  { id: "streaming", lufs: -14 },
  { id: "apple", lufs: -16 },
  { id: "club", lufs: -9 },
];

/** Tolerance in dB within which the mix counts as "on target". */
export const TARGET_TOLERANCE_DB = 1;
/** Recommended true-peak ceiling for lossy delivery. */
export const TRUE_PEAK_CEILING_DBTP = -1;
/** Lowest level drawn on the spectral balance bars. */
export const BAND_FLOOR_DB = -80;

export type TargetVerdict = { kind: "on" | "louder" | "quieter"; db: number };

/** Compares integrated loudness with a target. `db` is the absolute distance, rounded to 0.1. */
export function targetVerdict(integratedLufs: number, target: number): TargetVerdict {
  const delta = integratedLufs - target;
  const db = Math.round(Math.abs(delta) * 10) / 10;
  if (Math.abs(delta) <= TARGET_TOLERANCE_DB) return { kind: "on", db };
  return { kind: delta > 0 ? "louder" : "quieter", db };
}

export type PeakVerdict = "danger" | "warn" | "ok";

/** True-peak classification: above 0 dBTP clips after conversion, above the ceiling risks codec overs. */
export function truePeakVerdict(dbtp: number): PeakVerdict {
  if (dbtp > 0) return "danger";
  if (dbtp > TRUE_PEAK_CEILING_DBTP) return "warn";
  return "ok";
}

export type DynamicsVerdict = "squashed" | "typical" | "dynamic";

/** Peak-to-loudness ratio (true peak minus integrated LUFS) in dB. */
export function plrDb(integratedLufs: number, truePeakDbtp: number): number {
  return truePeakDbtp - integratedLufs;
}

export function dynamicsVerdict(plr: number): DynamicsVerdict {
  if (plr < 6) return "squashed";
  if (plr > 14) return "dynamic";
  return "typical";
}

export type BalanceFinding = "bassHeavy" | "thinLow" | "bright" | "dull";

/**
 * Rough spectral-balance rules of thumb from the five fixed band energies.
 * They flag only clear outliers; a genre-specific reference is still the better judge.
 */
export function balanceFindings(bands: {
  low_db: number;
  low_mid_db: number;
  mid_db: number;
  high_mid_db: number;
  high_db: number;
}): BalanceFinding[] {
  const findings: BalanceFinding[] = [];
  const lowVsMid = bands.low_db - bands.mid_db;
  if (lowVsMid > 12) findings.push("bassHeavy");
  else if (lowVsMid < 0) findings.push("thinLow");
  if (bands.high_mid_db - bands.mid_db > 0) findings.push("bright");
  else if (bands.high_db - bands.mid_db < -30) findings.push("dull");
  return findings;
}

export type StereoVerdict = "phase" | "wide" | "narrow" | "healthy";

export function stereoVerdict(correlation: number): StereoVerdict {
  if (correlation < 0) return "phase";
  if (correlation < 0.3) return "wide";
  if (correlation > 0.95) return "narrow";
  return "healthy";
}

/** Converts a linear peak to dBFS, flooring silence at -Infinity. */
export function linearToDb(linear: number): number {
  return linear > 0 ? 20 * Math.log10(linear) : Number.NEGATIVE_INFINITY;
}

/** Formats seconds as m:ss.s. */
export function formatClock(seconds: number): string {
  const safe = Math.max(0, seconds);
  const minutes = Math.floor(safe / 60);
  const rest = safe - minutes * 60;
  return `${minutes}:${rest.toFixed(1).padStart(4, "0")}`;
}

/** Formats a dB value for display; non-finite values read as minus infinity. */
export function formatDb(value: number | null | undefined, digits = 1): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return "-∞";
  return value.toFixed(digits);
}

/** True when the loudness block is present and the render was not digital silence. */
export function hasSignal(result: ProjectAnalysisResult): boolean {
  return result.analysis.loudness?.integrated_lufs != null;
}
