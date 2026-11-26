export type TimingKind = "ProcessingDuration" | "ArrivalInterval";

export interface AudioRuntimeMetrics {
  callback_timing_kind: TimingKind;
  callback_median_ns: number;
  callback_p99_ns: number;
  callback_worst_ns: number;
  xrun_count: number;
}

export function dspPercent(kind: TimingKind, p99Ns: number, budgetMs: number | null): number | null {
  return kind === "ProcessingDuration" && p99Ns > 0 && budgetMs !== null && budgetMs > 0
    ? p99Ns / (budgetMs * 10_000)
    : null;
}

export function dspTone(percent: number | null, xruns: number) {
  return xruns > 0 || (percent ?? 0) >= 90 ? "danger" : (percent ?? 0) >= 70 ? "warn" : "normal";
}
