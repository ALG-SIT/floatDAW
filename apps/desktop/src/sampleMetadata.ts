import type { MessageKey } from "./locales/en";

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
  /** `filename` candidates were stated in the file or folder name; `estimated` ones come from DSP. */
  tempo_candidates: { bpm: number; relation: string; periodicity: number; source: "estimated" | "filename" }[];
  key_candidates: { tonic: number; mode: string; correlation: number; source: "estimated" | "filename" }[];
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

/** Same range the backend validates for BPM filters (`SampleFilters` in sample_musical.rs). */
export const BPM_FILTER_MIN = 40;
export const BPM_FILTER_MAX = 300;

type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;

/** Localized name of an audio-embedding candidate label; unlisted labels stay readable. */
export function candidateLabel(t: Translate, kind: "genre" | "mood", label: string): string {
  const known: readonly string[] = kind === "genre" ? GENRE_CANDIDATES : MOOD_CANDIDATES;
  return known.includes(label) ? t(`loopFilter.${kind}.${label}` as MessageKey) : label.replace(/_/g, " ");
}

export function acousticSummary(t: Translate, tag?: AcousticCandidates): string {
  if (!tag || tag.status !== "candidate" || tag.source !== "audio_embedding") return t("loopMeta.acousticUnknown");
  const unknown = t("loopFilter.unknown");
  const genre = tag.genre.map(c => candidateLabel(t, "genre", c.label)).join(" / ") || unknown;
  const mood = tag.mood.map(c => candidateLabel(t, "mood", c.label)).join(" / ") || unknown;
  return t("loopMeta.acoustic", { genre, mood });
}

export function acousticDetail(t: Translate, tag?: AcousticCandidates): string {
  const ranked = [
    ...(tag?.genre ?? []).map(c => ({ label: candidateLabel(t, "genre", c.label), similarity: c.similarity })),
    ...(tag?.mood ?? []).map(c => ({ label: candidateLabel(t, "mood", c.label), similarity: c.similarity })),
  ].map(c => t("loopMeta.similarity", { label: c.label, value: c.similarity.toFixed(3) }));
  return [...ranked, tag?.uncertainty_reason ?? "not_indexed", t("loopMeta.acousticDetail")].join(" · ");
}

export const KEY_NAMES = ["C", "C♯/D♭", "D", "D♯/E♭", "E", "F", "F♯/G♭", "G", "G♯/A♭", "A", "A♯/B♭", "B"];

/** Short, localized parts of an estimate. Each part keeps its uncertainty marker. */
export function musicalParts(t: Translate, metadata: MusicalMetadata): string[] {
  const kind = metadata.sample_kind.value === "loop" ? t("loopMeta.kindLoop")
    : metadata.sample_kind.value === "oneshot" ? t("loopMeta.kindOneshot")
      : t("loopMeta.kindUnknown");
  const tempo = metadata.tempo_candidates.length
    ? t("loopMeta.bpm", { bpm: metadata.tempo_candidates.map(c => c.bpm.toFixed(1)).join(" / ") })
    : t("loopMeta.bpmUnknown");
  const keys = metadata.key_candidates.map(c => {
    const tonic = KEY_NAMES[c.tonic] ?? "?";
    if (c.mode === "major") return t("loopMeta.keyMajor", { tonic });
    if (c.mode === "minor") return t("loopMeta.keyMinor", { tonic });
    return `${tonic} ${c.mode}`;
  });
  const key = keys.length ? `${keys.join(" / ")}?` : t("loopMeta.keyUnknown");
  return [kind, tempo, key, ...(metadata.truncated ? [t("loopMeta.partial")] : [])];
}

export function musicalSummary(t: Translate, metadata: MusicalMetadata): string {
  return musicalParts(t, metadata).join(" · ");
}

/** One compact fact on a loop result row. `stated` facts came from the file name. */
export interface LoopFact { kind: "bpm" | "key" | "type" | "sound"; text: string; stated: boolean; title?: string }

const SHORT_KEY_NAMES = ["C", "C♯", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B"];

/**
 * Facts worth scanning in a result list: only what is known, best candidate first.
 * Unknown values are omitted instead of repeated as "unknown" on every row.
 */
export function loopFacts(t: Translate, metadata?: MusicalMetadata, acoustic?: AcousticCandidates | null): LoopFact[] {
  const facts: LoopFact[] = [];
  const tempo = metadata?.tempo_candidates[0];
  if (tempo) {
    const stated = tempo.source === "filename";
    const bpm = Math.abs(tempo.bpm - Math.round(tempo.bpm)) < 0.05 ? String(Math.round(tempo.bpm)) : tempo.bpm.toFixed(1);
    facts.push({ kind: "bpm", text: stated ? `${bpm} BPM` : t("loopMeta.bpm", { bpm }), stated, title: metadata!.tempo_candidates.map(c => `${c.bpm.toFixed(1)} BPM (${c.source})`).join(" · ") });
  }
  const key = metadata?.key_candidates[0];
  if (key) {
    const stated = key.source === "filename";
    const tonic = SHORT_KEY_NAMES[key.tonic] ?? "?";
    const text = key.mode === "major" ? tonic : key.mode === "minor" ? `${tonic}m` : `${tonic} ${key.mode}`;
    facts.push({ kind: "key", text: stated ? text : `${text}?`, stated, title: `${key.mode === "major" ? t("loopMeta.keyMajor", { tonic }) : key.mode === "minor" ? t("loopMeta.keyMinor", { tonic }) : text} · ${metadata!.key_basis}` });
  }
  const kind = metadata?.sample_kind;
  if (kind && kind.value !== "unknown") {
    const stated = kind.basis === "filename";
    const text = kind.value === "loop" ? t("loopMeta.kindLoop") : t("loopMeta.kindOneshot");
    facts.push({ kind: "type", text: stated ? text.replace(/[?？]$/, "") : text, stated, title: kind.basis });
  }
  if (acoustic?.status === "candidate" && acoustic.source === "audio_embedding") {
    const best = [
      ...acoustic.genre.slice(0, 1).map(c => candidateLabel(t, "genre", c.label)),
      ...acoustic.mood.slice(0, 1).map(c => candidateLabel(t, "mood", c.label)),
    ];
    if (best.length) facts.push({ kind: "sound", text: best.map(genre => t("loopE.candidate", { genre })).join(" · "), stated: false, title: acousticDetail(t, acoustic) });
  }
  return facts;
}
