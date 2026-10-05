export const FADER_MIN_DB = -90;
export const FADER_MAX_DB = 6;
export const UNITY_POSITION = 0.78;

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
