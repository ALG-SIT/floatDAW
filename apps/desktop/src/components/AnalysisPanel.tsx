import { LoudnessTrend } from "./LoudnessTrend";
import type { TrendSection } from "../loudnessTrendModel";
import { useState } from "react";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import { useAnalysisResult, type AnalysisChange, type AnalysisResultOptions } from "../useAnalysisResult";
import type { ProjectAnalysisResult } from "../types";
import "./analysis-panel-ux.css";
import {
  LOUDNESS_TARGETS,
  TRUE_PEAK_CEILING_DBTP,
  balanceFindings,
  formatClock,
  formatDb,
  stereoVerdict,
  targetVerdict,
  truePeakVerdict,
  type BalanceFinding,
  type Severity,
} from "../analysisModel";
import { Icon, type IconName } from "./Icon";

export interface AnalysisPanelProps extends AnalysisResultOptions {
  sections?: readonly TrendSection[];
  onPlaySection?: (section: TrendSection) => void;
  onLocate?: (start: number, end: number) => void;
}

const BAND_KEYS = [
  ["low_db", "analysis.bandLow"],
  ["low_mid_db", "analysis.bandLowMid"],
  ["mid_db", "analysis.bandMid"],
  ["high_mid_db", "analysis.bandHighMid"],
  ["high_db", "analysis.bandHigh"],
] as const satisfies readonly (readonly [string, MessageKey])[];

const BAND_SHORT: Record<(typeof BAND_KEYS)[number][0], MessageKey> = {
  low_db: "analysis.bandShortLow",
  low_mid_db: "analysis.bandShortLowMid",
  mid_db: "analysis.bandShortMid",
  high_mid_db: "analysis.bandShortHighMid",
  high_db: "analysis.bandShortHigh",
};

const FINDING_BAND: Record<BalanceFinding, (typeof BAND_KEYS)[number][0]> = {
  bassHeavy: "low_db",
  thinLow: "low_db",
  bright: "high_mid_db",
  dull: "high_db",
};

const MAX_CLIP_ROWS = 5;
const BAND_CHART_FLOOR_DB = -60;

function bandHeight(db: number) {
  return Math.max(0, Math.min(100, (db - BAND_CHART_FLOOR_DB) / -BAND_CHART_FLOOR_DB * 100));
}

function displayDb(value: number | null | undefined, digits = 1) {
  return formatDb(value, digits).replace(/^-/, "−");
}

/** Context-panel "Analysis" tab: offline mix analysis with delivery-target guidance. */
export function AnalysisPanel({ sections, onPlaySection, onLocate, ...options }: AnalysisPanelProps) {
  const { t, language } = useI18n();
  const { store, section } = options;
  const { effectiveScope, loopUsable, sectionUsable, status, result, error, measuredAt, analyze, canAnalyze, change } = useAnalysisResult(options);
  const stale = change === "mix" || change === "range";

  return (
    <section
      id="context-panel-analysis"
      className="analysis-panel"
      role="tabpanel"
      aria-labelledby="context-tab-analysis"
    >
      <div className="analysis-controls">
        <h3 className="analysis-range-heading">{t("analysis.scope")}</h3>
        <div className="analysis-scope" role="group" aria-label={t("analysis.scope")}>
          <button
            type="button"
            className={effectiveScope === "project" ? "active" : ""}
            aria-pressed={effectiveScope === "project"}
            onClick={() => store.select("project")}
          >
            {t("partF.wholeSong")}
          </button>
          <button
            type="button"
            className={effectiveScope === "loop" ? "active" : ""}
            aria-pressed={effectiveScope === "loop"}
            disabled={!loopUsable}
            title={loopUsable ? undefined : t("analysis.scopeLoopDisabled")}
            onClick={() => store.select("loop")}
          >
            {t("partF.loopRange")}
          </button>
          {(section || Boolean(sections?.length) || effectiveScope === "section") && <button
            type="button"
            className={effectiveScope === "section" ? "active" : ""}
            aria-pressed={effectiveScope === "section"}
            disabled={!sectionUsable}
            title={section?.name}
            onClick={() => store.select("section")}
          >
            {t("partF.section")}
          </button>}
        </div>
        <button
          type="button"
          className="analysis-run"
          disabled={!canAnalyze}
          onClick={analyze}
        >
          {status === "loading" ? t("analysis.analyzing") : t("partF.analyze")}
        </button>
      </div>

      {status === "loading" && (
        <div className="analysis-status" role="status">
          <span className="analysis-spinner" aria-hidden="true" />
          {t("analysis.rendering")}
        </div>
      )}
      {status === "error" && error && (
        <div className="analysis-banner danger" role="alert">
          {t("analysis.failed", { message: error })}
        </div>
      )}
      {status === "idle" && !result && <div className="analysis-empty">
        <p>{t("anz.unmeasured")}</p><button type="button" onClick={analyze}>{t("anz.analyzeRange")}</button>
      </div>}

      {result && <AnalysisResults
        result={result}
        measuredTime={measuredAt === null ? null : new Date(measuredAt).toLocaleTimeString(language, { hour: "2-digit", minute: "2-digit" })}
        change={change}
        sections={sections}
        onReanalyze={canAnalyze ? analyze : undefined}
        onLocate={!stale ? onLocate : undefined}
        onPlaySection={status === "done" && !stale ? onPlaySection : undefined}
      />}

    </section>
  );
}

interface SummaryChip {
  id: "loudness" | "peak" | "balance" | "stereo" | "clipping";
  label: MessageKey;
  severity: Severity;
  message: string;
}

const CHIP_ICON: Record<Severity, IconName> = { ok: "check", info: "info", warn: "alert", danger: "close" };

function AnalysisResults({ result, measuredTime, change, sections, onReanalyze, onPlaySection, onLocate }: {
  result: ProjectAnalysisResult;
  measuredTime: string | null;
  change: AnalysisChange;
  sections?: AnalysisPanelProps["sections"];
  onReanalyze?: () => void;
  onPlaySection?: AnalysisPanelProps["onPlaySection"];
  onLocate?: AnalysisPanelProps["onLocate"];
}) {
  const { t } = useI18n();
  const [openCheck, setOpenCheck] = useState<SummaryChip["id"] | null>(null);
  const { analysis, stereo } = result;
  const stale = change === "mix" || change === "range";
  const changeText = change === "mix" ? t("partF.stale") : change === "range" ? t("analysis.rangeChanged") : t("analysis.playbackOnlyChanged");
  const sampleRate = analysis.sample_rate || 48_000;
  const { start_sample: start, end_sample: end } = result.range;
  const { loudness, spectrum } = analysis;
  const clipping = analysis.diagnostics?.clipping ?? [];
  const clock = (sample: number) => formatClock(sample / sampleRate).replace(/\.0$/, "");
  const metadata = <p className="analysis-meta analysis-result-meta">
    <span>{clock(start)}–{clock(end)}</span>
    {measuredTime && <span>{t("partF.measuredAt", { time: measuredTime })}</span>}
    {change !== "none" && <span className={stale ? "sev-warn" : "sev-info"} role="status"
      title={change === "mix" ? t("analysis.stale") : undefined} aria-label={change === "mix" ? t("analysis.stale") : undefined}>{changeText}</span>}
    {onReanalyze && <button type="button" className="analysis-reanalyze" onClick={onReanalyze}>{t("partF.reanalyze")}</button>}
  </p>;
  const fidelity = <>
    {result.truncated && <div className="analysis-banner warn">{t("analysis.truncated")}</div>}
    {result.fidelity.status !== "full" && <div className="analysis-banner warn">{
      result.fidelity.status === "degraded" && result.fidelity.warnings.some(w => w.code === "plugin_automation_skipped")
        ? t("plugin.automationSkipped") : t("analysis.degraded")
    }</div>}
  </>;

  const integrated = loudness?.integrated_lufs;
  const peak = loudness?.true_peak_dbtp;
  const peakVerdict = typeof peak === "number" && Number.isFinite(peak) ? truePeakVerdict(peak) : null;
  // The IPC JSON encodes -Infinity as null. A missing integrated value alone
  // also occurs below the loudness gate or without a full 400 ms window.
  const silent = !!loudness && analysis.frames > 0 && integrated == null && (peak == null || peak === -Infinity);
  const duration = analysis.frames / sampleRate;
  const max3 = duration < 3 ? `— (${t("analysis.under3Seconds")})`
    : loudness?.max_short_term_lufs == null && !silent ? "—" : displayDb(loudness?.max_short_term_lufs);
  const findings = spectrum && !silent ? balanceFindings(spectrum.bands) : [];
  const stereoKind = stereo && !silent ? stereoVerdict(stereo.correlation) : null;
  const streamingTarget = LOUDNESS_TARGETS[0].lufs;
  const streaming = typeof integrated === "number" && Number.isFinite(integrated) ? targetVerdict(integrated, streamingTarget) : null;
  const targetDelta = !streaming ? null : streaming.kind === "on" ? <Icon name="check" size={12} />
    : `${streaming.kind === "louder" ? "+" : "−"}${formatDb(streaming.db)} dB`;
  const correlation = stereo ? `${t("analysis.correlation")} ${stereo.correlation.toFixed(2)}` : "";
  const checks: (SummaryChip & { value: string })[] = [];
  if (streaming) checks.push({
    id: "loudness", label: "partF.loudness", value: `${displayDb(integrated)} LUFS`,
    severity: streaming.kind === "on" ? "ok" : "warn",
    message: t(`analysis.sum.loudness.${streaming.kind}`, { db: streaming.db.toFixed(1) }),
  });
  if (peakVerdict) checks.push({
    id: "peak", label: "analysis.chip.peak", value: `${displayDb(peak)} dBTP`, severity: peakVerdict,
    message: peakVerdict === "warn"
      ? t("partF.peakWarning", { ceiling: displayDb(TRUE_PEAK_CEILING_DBTP) })
      : t(`analysis.sum.peak.${peakVerdict}`),
  });
  if (spectrum && !silent) checks.push({
    id: "balance", label: "partF.tonalBalance", severity: findings.length ? "warn" : "ok",
    value: t(findings.length ? "partF.review" : "partF.balanced"),
    message: t(`analysis.sum.balance.${findings[0] ?? "ok"}`),
  });
  if (stereoKind) checks.push({
    id: "stereo", label: "analysis.chip.stereo", value: correlation,
    severity: stereoKind === "healthy" ? "ok" : stereoKind === "phase" ? "danger" : "warn",
    message: t(`analysis.sum.stereo.${stereoKind}`),
  });
  if (analysis.diagnostics && !silent) checks.push({
    id: "clipping", label: "analysis.chip.clipping", severity: clipping.length ? "danger" : "ok",
    value: clipping.length ? String(clipping.length) : t("partF.none"),
    message: clipping.length ? t("analysis.sum.clipping.found", { count: clipping.length }) : t("analysis.sum.clipping.none"),
  });

  return (
    <div className="analysis-results">
      <div className="analysis-hero">
        <div><strong>{streaming || silent ? displayDb(integrated) : "—"}</strong><span>{t(start === 0 && end === result.project_end_sample
          ? "partF.songAverage" : "partF.rangeAverage")}</span></div>
        <div>{streaming && <span>{t("partF.streamingTarget")} {displayDb(streamingTarget, 0)} <b className={streaming.kind === "on" ? "sev-ok" : "sev-warn"}>{targetDelta}</b></span>}
          <span>{t("partF.max3")} {max3} · {t("analysis.chip.peak")} {peakVerdict || silent ? displayDb(peak) : "—"}</span></div>
      </div>
      {metadata}{fidelity}
      {!streaming && <div className="analysis-banner info" role="status">{t(silent ? "analysis.silent"
        : duration < 0.4 && analysis.frames > 0 ? "analysis.underGatingWindow"
        : peakVerdict ? "analysis.belowLoudnessGate" : "analysis.loudnessUnavailable")}</div>}
      {!stale && !silent && <LoudnessTrend result={result} sections={sections ?? []} target={LOUDNESS_TARGETS[0].lufs} onPlay={onPlaySection} />}
      {checks.length > 0 && <ul className="analysis-checks" aria-label={t("analysis.summary")}>
        {checks.map(check => (
          <li key={check.id} data-chip={check.id} data-severity={check.severity}>
            <button type="button" className="analysis-check" aria-expanded={openCheck === check.id} aria-controls={`analysis-check-${check.id}`} onClick={() => setOpenCheck(openCheck === check.id ? null : check.id)}>
              <span className={`sev-${check.severity}`} aria-hidden="true"><Icon name={CHIP_ICON[check.severity]} size={12} /></span>
              <strong>{t(check.label)}</strong><span className="analysis-check-value">{check.value}</span>
            </button>
            <div className="analysis-check-details" id={`analysis-check-${check.id}`} hidden={openCheck !== check.id}>
              <p>{check.message}</p>
              {check.id === "clipping" && onLocate && clipping.slice(0, MAX_CLIP_ROWS).map(range => {
                const sample = start + range.start_frame;
                const section = sections?.find(item => item.start <= sample && sample < item.end);
                const time = clock(sample);
                return <button key={range.start_frame} type="button" className="analysis-locate" onClick={() => onLocate(sample, start + range.end_frame)}>
                  {t("partF.locateAt", { time: section ? t("partF.sectionTime", { section: section.name, time }) : time })}
                </button>;
              })}
            </div>
          </li>
        ))}
      </ul>}
      {!silent && (spectrum || stereo) && <div className="analysis-charts">
        {spectrum && <section>
          <h3>{t("partF.bandsGuide")}</h3>
          <SpectrumChart bands={spectrum.bands} flagged={new Set(findings.map(finding => FINDING_BAND[finding]))} />
        </section>}
        {stereo && <section>
          <h3>{t("analysis.chip.stereo")}</h3>
          <div className="analysis-correlation" role="meter" aria-label={t("analysis.gauge.correlation")}
            aria-valuemin={-1} aria-valuemax={1} aria-valuenow={stereo.correlation}>
            <div className="analysis-correlation-scale" aria-hidden="true"><span>−1</span><span>0</span><span>+1</span></div>
            <div className="analysis-correlation-track"><i style={{ left: `${(stereo.correlation + 1) * 50}%` }} /></div>
          </div>
          <strong className="analysis-correlation-value">{correlation}</strong>
          <div className="analysis-width">{t("partF.stereoWidth")} {stereo.width_db === null ? "—" : `${displayDb(stereo.width_db)} dB`}</div>
        </section>}
      </div>}
    </div>
  );
}

function SpectrumChart({ bands, flagged }: {
  bands: NonNullable<ProjectAnalysisResult["analysis"]["spectrum"]>["bands"];
  flagged: Set<string>;
}) {
  const { t } = useI18n();
  const mid = bands.mid_db;
  // Retain the panel’s existing rough mid-relative guide; verdicts still use balanceFindings.
  const guideBottom = bandHeight(mid - 12);
  const guideHeight = bandHeight(mid + 6) - guideBottom;
  return <div className="analysis-bands" role="group" aria-label={t("analysis.spectrum")}>
    {BAND_KEYS.map(([key, label]) => {
      const value = bands[key];
      const height = bandHeight(Number.isFinite(value) ? value : BAND_CHART_FLOOR_DB);
      const isFlagged = flagged.has(key);
      return <div key={key} role="meter" aria-label={t(label)}
        aria-valuemin={BAND_CHART_FLOOR_DB} aria-valuemax={0} aria-valuenow={BAND_CHART_FLOOR_DB - height * BAND_CHART_FLOOR_DB / 100}
        aria-valuetext={`${formatDb(value)} dB${isFlagged ? ` (${t("analysis.chart.flagged")})` : ""}`}
        data-flagged={isFlagged ? "true" : undefined}>
        <div className="analysis-band-plot" aria-hidden="true">
          {Number.isFinite(mid) && <i className="analysis-band-reference" style={{ bottom: `${guideBottom}%`, height: `${guideHeight}%` }} />}
          <i className="analysis-band-fill" style={{ height: `${height}%` }} />
          <span className="analysis-band-readout" style={{ bottom: `${height}%` }}>{displayDb(value, 0)}</span>
        </div>
        <span className="analysis-band-label" title={t(label)}>{t(BAND_SHORT[key])}</span>
      </div>;
    })}
  </div>;
}
