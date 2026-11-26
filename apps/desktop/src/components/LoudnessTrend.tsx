import { useI18n } from "../i18n";
import { loudnessTrend, type TrendSection } from "../loudnessTrendModel";
import type { ProjectAnalysisResult } from "../types";
import "./loudness-trend.css";

export function LoudnessTrend({ result, sections, target, onPlay }: {
  result: ProjectAnalysisResult;
  sections: readonly TrendSection[];
  target: number;
  onPlay?: (section: TrendSection) => void;
}) {
  const { t, language } = useI18n();
  const { range, analysis } = result;
  const trend = loudnessTrend(result.short_term_series, range, analysis.sample_rate, sections);
  const values = trend.points.flatMap(point => point.lufs === null ? [] : [point.lufs]);
  if (!values.length) return null;

  const min = Math.min(target - 12, ...values);
  const max = Math.max(target + 6, ...values) + 2;
  const x = (sample: number) => 100 * (sample - range.start_sample) / (range.end_sample - range.start_sample);
  const y = (lufs: number) => 23 + 71 * (max - lufs) / (max - min);
  let penDown = false;
  const path = trend.points.map(point => {
    if (point.lufs === null) { penDown = false; return ""; }
    const px = x(point.sample);
    const py = y(point.lufs);
    // Give isolated observations a dot without stretching them across missing windows.
    const command = penDown ? `L${px},${py}` : `M${px},${py}h0.01`;
    penDown = true;
    return command;
  }).join(" ");
  const finding = trend.finding;
  const message = finding && t(finding.difference > 0 ? "loudV5.louder" : "loudV5.quieter", {
    name: finding.section.name,
    distance: new Intl.NumberFormat(language, { minimumFractionDigits: 1, maximumFractionDigits: 1 }).format(Math.abs(finding.difference)),
  });

  return (
    <div className="analysis-card loudness-trend">
      <header><h3>{t("loudV5.title")}</h3><span>{t("loudV5.shortTerm")}</span></header>
      <div className="loudness-trend-plot" role="img" aria-label={t("loudV5.title")}>
        {trend.sections.map(section => (
          <div className={`loudness-trend-section${section.id === finding?.section.id ? " highlighted" : ""}`}
            key={section.id} style={{ left: `${x(section.start)}%`, width: `${x(section.end) - x(section.start)}%` }}>
            <span title={section.name}>{section.name}</span>
          </div>
        ))}
        <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
          <line className="loudness-trend-target" x1="0" x2="100" y1={y(target)} y2={y(target)} vectorEffect="non-scaling-stroke" />
          <path className="loudness-trend-line" d={path} vectorEffect="non-scaling-stroke" />
        </svg>
        <span className="loudness-trend-target-label" style={{ top: `${y(target)}%` }}>{t("loudV5.target", { value: target })}</span>
      </div>
      {finding && (onPlay ? (
        <button className="loudness-trend-finding" type="button" onClick={() => onPlay(finding.section)}>
          <strong>{message}</strong><span>{t("loudV5.play")}</span>
        </button>
      ) : <p className="loudness-trend-finding"><strong>{message}</strong></p>)}
    </div>
  );
}
