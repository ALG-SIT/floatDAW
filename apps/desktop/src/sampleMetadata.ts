/** DSP estimates are candidates, never calibrated probabilities or filename facts. */
export type SampleKind = "loop" | "oneshot" | "unknown";
export interface SampleFilters {
  sample_kind?: SampleKind;
  bpm_min?: number;
  bpm_max?: number;
  key_tonic?: number;
  key_mode?: "major" | "minor";
  /** Uncalibrated audio_embedding candidates only; never filename/path tags. */
  genre?: string;
  mood?: string;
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
export const GENRE_CANDIDATES = ["electronic", "hip_hop", "rock", "jazz", "classical", "ambient"] as const;
export const MOOD_CANDIDATES = ["energetic", "calm", "dark", "bright", "melancholic", "dreamy"] as const;
export interface AcousticCandidates {
  status: "candidate" | "unknown";
  source: "audio_embedding";
  genre: { label: string; similarity: number }[];
  mood: { label: string; similarity: number }[];
  uncertainty_reason: string;
}
export function acousticSummary(tag?: AcousticCandidates): string {
  if (!tag || tag.status !== "candidate" || tag.source !== "audio_embedding") return "Audio candidates: unknown";
  return `Audio candidates: genre ${tag.genre.map(c => c.label).join(" / ") || "unknown"} · mood ${tag.mood.map(c => c.label).join(" / ") || "unknown"}`;
}
export function acousticDetail(tag?: AcousticCandidates): string {
  return [...(tag?.genre ?? []), ...(tag?.mood ?? [])].map(c => `${c.label}: similarity ${c.similarity.toFixed(3)}`).concat(tag?.uncertainty_reason ?? "not indexed", "Uncalibrated cosine rankings, not probabilities or genre/mood facts. Source: audio_embedding; filename/path tags are separate.").join(" · ");
}
export const KEY_NAMES = ["C", "C♯/D♭", "D", "D♯/E♭", "E", "F", "F♯/G♭", "G", "G♯/A♭", "A", "A♯/B♭", "B"];
export function musicalSummary(metadata: MusicalMetadata): string {
  const kind = metadata.sample_kind.value === "unknown" ? "kind unknown" : `${metadata.sample_kind.value}?`;
  const tempo = metadata.tempo_candidates.length ? `${metadata.tempo_candidates.map(c => c.bpm.toFixed(1)).join(" / ")} BPM?` : "BPM unknown";
  const key = metadata.key_candidates.length ? `${metadata.key_candidates.map(c => `${KEY_NAMES[c.tonic]} ${c.mode}`).join(" / ")}?` : "key unknown";
  return `Estimated: ${kind} · ${tempo} · ${key}${metadata.truncated ? " · partial audio" : ""}`;
}
