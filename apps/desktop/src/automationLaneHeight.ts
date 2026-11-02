export const DEFAULT_AUTOMATION_LANE_HEIGHT = 60;
export const MIN_AUTOMATION_LANE_HEIGHT = 48;
export const MAX_AUTOMATION_LANE_HEIGHT = 240;
const KEY = "float-automation-lane-heights";

export function clampAutomationLaneHeight(value: number): number {
  return Number.isFinite(value) ? Math.max(MIN_AUTOMATION_LANE_HEIGHT, Math.min(MAX_AUTOMATION_LANE_HEIGHT, Math.round(value))) : DEFAULT_AUTOMATION_LANE_HEIGHT;
}
export function readAutomationLaneHeights(): Record<string, number> {
  try {
    const data: unknown = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    if (!data || typeof data !== "object" || Array.isArray(data)) return {};
    return Object.fromEntries(Object.entries(data).filter((entry): entry is [string, number] => typeof entry[1] === "number" && Number.isFinite(entry[1])).map(([id, value]) => [id, clampAutomationLaneHeight(value)]));
  } catch { return {}; }
}
export function writeAutomationLaneHeights(heights: Record<string, number>): void {
  try { localStorage.setItem(KEY, JSON.stringify(heights)); } catch { /* Preference storage may be unavailable. */ }
}
