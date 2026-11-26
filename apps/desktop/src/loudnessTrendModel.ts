import type { ProjectAnalysisResult } from "./types";

import type { SongSection } from "./songMap";

export type TrendSection = Pick<SongSection, "id" | "name" | "start" | "end">;

export function loudnessTrend(
  series: ProjectAnalysisResult["short_term_series"],
  range: ProjectAnalysisResult["range"],
  sampleRate: number,
  songSections: readonly TrendSection[],
) {
  const points = series?.values.map((value, index) => ({
    sample: range.start_sample + series.first_frame + index * series.interval_frames,
    lufs: value !== null && Number.isFinite(value) ? value : null,
  })).filter(point => point.sample < range.end_sample) ?? [];
  const sections = songSections.flatMap(section => {
    const start = Math.max(section.start, range.start_sample);
    const end = Math.min(section.end, range.end_sample);
    return end > start ? [{ ...section, start, end }] : [];
  }).sort((a, b) => a.start - b.start).filter((section, index, all) => !index || all[index - 1].start !== section.start);

  const halfWindow = Math.floor(sampleRate * 3 / 2);
  const measurements = sections.flatMap(section => {
    const values = points.flatMap(({ sample, lufs }) => (
      lufs !== null && sample - halfWindow >= section.start && sample + Math.ceil(sampleRate * 3 / 2) <= section.end
        ? [10 ** (lufs / 10)] : []
    ));
    // A single observation is not representative of a whole section.
    return values.length >= 2 ? [{ section, count: values.length, energy: values.reduce((a, b) => a + b, 0) }] : [];
  });
  let finding: { section: TrendSection; difference: number } | null = null;
  for (const item of measurements) {
    const others = measurements.filter(other => other !== item);
    if (!others.length) continue;
    const otherEnergy = others.reduce((sum, other) => sum + other.energy, 0);
    const otherCount = others.reduce((sum, other) => sum + other.count, 0);
    const difference = 10 * Math.log10((item.energy / item.count) / (otherEnergy / otherCount));
    // 3 LU is about twice the weighted signal energy: flag contrasts, not small fluctuations.
    if (Math.abs(difference) < 3) continue;
    if (!finding || Math.abs(difference) > Math.abs(finding.difference) + 1e-9
      || (Math.abs(Math.abs(difference) - Math.abs(finding.difference)) < 1e-9 && difference > finding.difference)) {
      finding = { section: item.section, difference };
    }
  }
  return { points, sections, finding };
}
