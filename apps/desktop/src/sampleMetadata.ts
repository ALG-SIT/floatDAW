/** DSP estimates are candidates, never calibrated probabilities or filename facts. */
export type SampleKind = "loop" | "oneshot" | "unknown";
export interface SampleFilters {
  sample_kind?: SampleKind;
  bpm_min?: number;
  bpm_max?: number;
  key_tonic?: number;
  key_mode?: "major" | "minor";
}
export interface MusicalMetadata {
  analyzer_version: number;
  source: "estimated";
  sample_kind: { value: SampleKind; basis: string; confidence: "tentative" | "unknown" };
  tempo_candidates: { bpm: number; relation: string; periodicity: number; source: "estimated" }[];
  key_candidates: { tonic: number; mode: string; correlation: number; source: "estimated" }[];
  key_basis: string;
  analyzed_seconds: number;
  truncated: boolean;
}
export const KEY_NAMES = ["C", "C♯/D♭", "D", "D♯/E♭", "E", "F", "F♯/G♭", "G", "G♯/A♭", "A", "A♯/B♭", "B"];
export function musicalSummary(metadata: MusicalMetadata): string {
  const kind = metadata.sample_kind.value === "unknown" ? "kind unknown" : `${metadata.sample_kind.value}?`;
  const tempo = metadata.tempo_candidates.length ? `${metadata.tempo_candidates.map(c => c.bpm.toFixed(1)).join(" / ")} BPM?` : "BPM unknown";
  const key = metadata.key_candidates.length ? `${metadata.key_candidates.map(c => `${KEY_NAMES[c.tonic]} ${c.mode}`).join(" / ")}?` : "key unknown";
  return `Estimated: ${kind} · ${tempo} · ${key}${metadata.truncated ? " · partial audio" : ""}`;
}
