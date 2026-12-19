export const FADER_MIN_DB = -90;
export const FADER_MAX_DB = 6;
export const UNITY_POSITION = 0.78;

// Strip only: the last printed interval includes a short tail to the legacy silence stop.
export const STRIP_TICKS = [6, 3, 0, -3, -6, -10, -15, -20, -30, -40, FADER_MIN_DB];
const stripDepth = [0, .10, .20, .30, .40, .51, .61, .71, .82, .91, .965, 1];
const stripDb = [...STRIP_TICKS.slice(0, -1), -60, FADER_MIN_DB];
export const METER_TICKS = [0, 3, 6, 9, 12, 15, 18, 21, 24, 30, 35, 40, 50, 60];
const meterDepth = METER_TICKS.map((_, i) => i / (METER_TICKS.length - 1));

function interpolate(value: number, from: number[], to: number[]): number {
  const ascending = from[0] < from[1];
  const i = from.findIndex(stop => ascending ? stop >= value : stop <= value);
  if (i < 0) return to[to.length - 1];
  if (i === 0) return to[0];
  const fraction = (value - from[i - 1]) / (from[i] - from[i - 1]);
  return to[i - 1] + fraction * (to[i] - to[i - 1]);
}

export const stripDbToUnit = (db: number) => 1 - interpolate(db, stripDb, stripDepth);
export const stripUnitToDb = (unit: number) => interpolate(1 - unit, stripDepth, stripDb);
/**
 * Unlabelled strip ticks: three per printed interval, placed on the same
 * curve as the labelled ticks so every minor tick sits between two majors.
 * Values are fader units (0 = bottom, 1 = top).
 */
export const STRIP_MINOR_TICK_UNITS: readonly number[] = STRIP_TICKS.slice(1).flatMap((db, i) => {
  const upper = stripDbToUnit(STRIP_TICKS[i]);
  const lower = stripDbToUnit(db);
  return [1, 2, 3].map(step => upper + (lower - upper) * step / 4);
});
export const stripMeterUnit = (amplitude: number) => 1 - interpolate(-20 * Math.log10(amplitude), METER_TICKS, meterDepth);

export function dbToUnit(db: number): number {
  const clamped = Math.max(FADER_MIN_DB, Math.min(FADER_MAX_DB, db));
  if (clamped <= 0) {
    const normalized = (clamped - FADER_MIN_DB) / -FADER_MIN_DB;
    return UNITY_POSITION * Math.pow(normalized, 0.42);
  }
  return UNITY_POSITION + (clamped / FADER_MAX_DB) * (1 - UNITY_POSITION);
}

export function unitToDb(unit: number): number {
  const clamped = Math.max(0, Math.min(1, unit));
  if (clamped <= UNITY_POSITION) {
    const normalized = Math.pow(clamped / UNITY_POSITION, 1 / 0.42);
    return FADER_MIN_DB + normalized * -FADER_MIN_DB;
  }
  return ((clamped - UNITY_POSITION) / (1 - UNITY_POSITION)) * FADER_MAX_DB;
}

export function snapDb(db: number, threshold = 0.7): number {
  for (const point of [0, -3, -6, -9, -12]) {
    if (Math.abs(db - point) <= threshold) return point;
  }
  return db;
}

/** Single glyph for "no signal" (U+2212 MINUS SIGN + INFINITY), shared by every meter/fader readout. */
export const NEG_INFINITY = "−∞";
/** Placeholder for loudness values that have not been measured yet. */
export const NO_READING = "—";

export function formatDb(db: number): string {
  return db <= FADER_MIN_DB ? NEG_INFINITY : `${db > 0 ? "+" : ""}${db.toFixed(1)}`;
}

/**
 * Loudness/peak readout. At or below `floor` (or non-finite) there is no signal:
 * shows `empty` (default "−∞"). Integrated/short-term readouts pass NO_READING
 * because "−∞ LUFS" is meaningless before anything has been measured.
 */
export function formatLevelReadout(value: number, floor = -70, empty: string = NEG_INFINITY): string {
  if (!Number.isFinite(value) || value <= floor) return empty;
  return value.toFixed(1);
}
