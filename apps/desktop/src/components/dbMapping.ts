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

export function formatDb(db: number): string {
  return db <= FADER_MIN_DB ? "−∞" : `${db > 0 ? "+" : ""}${db.toFixed(1)}`;
}
