import { LoudnessTrend } from "./LoudnessTrend";
import type { TrendSection } from "../loudnessTrendModel";
import { useState } from "react";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import {
  runAnalysis,
  setAnalysisScope,
  useAnalysisStore,
  type AnalysisScope,
} from "../analysisStore";
import type { ProjectAnalysisResult } from "../types";
import "./analysis-panel-ux.css";
import {
  LOUDNESS_TARGETS,
  TRUE_PEAK_CEILING_DBTP,
  balanceFindings,
  dynamicsVerdict,
  formatClock,
  formatDb,
  hasSignal,
  plrDb,
  stereoVerdict,
  targetVerdict,
  truePeakVerdict,
  type BalanceFinding,
  type Severity,
} from "../analysisModel";

export interface AnalysisPanelProps {
  /** Current project revision; a different revision than the analysed one marks the result stale. */
  revision: number;
  section?: { name: string; start: number; end: number };
  sections?: readonly TrendSection[];
  onPlaySection?: (section: TrendSection) => void;
  onLocate?: (start: number, end: number) => void;
  /** Loop region in samples, when the transport has one. */
  loop: { enabled: boolean; start: number; end: number } | null;
}

type Scope = AnalysisScope;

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
/** Shared SVG coordinate width; every graphic scales to the card width. */
const W = 400;
const PAD = 12;
const LUFS_MIN = -30;
const LUFS_MAX = -5;
const TP_MIN = -12;
const TP_MAX = 3;
const BAND_CHART_FLOOR_DB = -60;

function clamp(v: number, lo: number, hi: number) {
  return Math.max(lo, Math.min(hi, v));
}

/** Maps a value in [min, max] to an x coordinate inside the padded SVG width. */
function sx(v: number, min: number, max: number) {
  return PAD + ((clamp(v, min, max) - min) / (max - min)) * (W - PAD * 2);
}

function sevOfPeak(v: "danger" | "warn" | "ok"): Severity {
  return v;
}

/** Context-panel "Analysis" tab: offline mix analysis with delivery-target guidance. */
export function AnalysisPanel({ revision, loop, section, sections, onPlaySection, onLocate }: AnalysisPanelProps) {
  const { t, language } = useI18n();
  const { scope, status, result, error, measuredAt } = useAnalysisStore();
  const loopUsable = Boolean(loop && loop.enabled && loop.end > loop.start);

  const effectiveScope: Scope = scope === "loop" && !loopUsable || scope === "section" && !section ? "project" : scope;
  const selectedRange = effectiveScope === "section" ? section : effectiveScope === "loop" ? loop : null;
  const analyze = () => {
    void runAnalysis(selectedRange ? { start_sample: selectedRange.start, end_sample: selectedRange.end } : null);
  };

  const stale = result !== null && status !== "loading" && result.revision !== revision;

  return (
    <section
      id="context-panel-analysis"
      className="analysis-panel"
      role="tabpanel"
      aria-labelledby="context-tab-analysis"
    >
      <div className="analysis-controls">
        <div className="analysis-scope" role="group" aria-label={t("analysis.scope")}>
          <button
            type="button"
            className={effectiveScope === "project" ? "active" : ""}
            aria-pressed={effectiveScope === "project"}
            onClick={() => setAnalysisScope("project")}
          >
            {t("analysis.scopeProject")}
          </button>
          <button
            type="button"
            className={effectiveScope === "loop" ? "active" : ""}
            aria-pressed={effectiveScope === "loop"}
            disabled={!loopUsable}
            title={loopUsable ? undefined : t("analysis.scopeLoopDisabled")}
            onClick={() => setAnalysisScope("loop")}
          >
            {t("analysis.scopeLoop")}
          </button>
          {section && <button type="button" className={effectiveScope === "section" ? "active" : ""} aria-pressed={effectiveScope === "section"} title={section.name} onClick={() => setAnalysisScope("section")}>{t("partF.section")}</button>}
        </div>
        <button
          type="button"
          className="analysis-run"
          disabled={status === "loading"}
          onClick={analyze}
        >
          {status === "loading"
            ? t("analysis.analyzing")
            : result
              ? t("analysis.reanalyze")
              : t("analysis.analyze")}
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
      {status === "idle" && !result && <p className="analysis-empty">{t("analysis.empty")}</p>}

      {result && <AnalysisResults
        result={result}
        measuredTime={measuredAt === null ? null : new Date(measuredAt).toLocaleTimeString(language, { hour: "2-digit", minute: "2-digit" })}
        stale={stale}
        sections={stale || result.revision !== revision ? undefined : sections}
        onPlaySection={status === "done" && !stale ? onPlaySection : undefined}
        onLocate={stale ? undefined : onLocate}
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

const CHIP_GLYPH: Record<Severity, string> = { ok: "✓", info: "i", warn: "!", danger: "✕" };

function AnalysisResults({ result, measuredTime, stale, sections, onPlaySection, onLocate }: {
  result: ProjectAnalysisResult;
  measuredTime: string | null;
  stale: boolean;
  sections?: AnalysisPanelProps["sections"];
  onPlaySection?: AnalysisPanelProps["onPlaySection"];
  onLocate?: AnalysisPanelProps["onLocate"];
}) {
  const { t } = useI18n();
  const [openCheck, setOpenCheck] = useState<SummaryChip["id"] | null>(null);
  const { analysis, stereo } = result;
  const sampleRate = analysis.sample_rate || 48_000;
  const loudness = analysis.loudness;
  const spectrum = analysis.spectrum;
  const clipping = analysis.diagnostics?.clipping ?? [];
  const startSeconds = result.range.start_sample / sampleRate;
  const lengthSeconds = (result.range.end_sample - result.range.start_sample) / sampleRate;

  const metadata = <p className="analysis-meta analysis-result-meta">
    <span>{t("analysis.measured", { from: formatClock(startSeconds), length: formatClock(lengthSeconds) })}</span>
    {measuredTime && <span>{measuredTime}</span>}
    {stale && <span className="sev-warn" role="status" title={t("analysis.stale")} aria-label={t("analysis.stale")}>{t("partF.stale")}</span>}
  </p>;

  if (!hasSignal(result) || !loudness) {
    return (
      <div className="analysis-results">
        {metadata}
        <div className="analysis-banner info" role="status">{t("analysis.silent")}</div>
      </div>
    );
  }

  const integrated = loudness.integrated_lufs as number;
  const peakVerdict = truePeakVerdict(loudness.true_peak_dbtp);
  const plr = plrDb(integrated, loudness.true_peak_dbtp);
  const dynamics = dynamicsVerdict(plr);
  const findings = spectrum ? balanceFindings(spectrum.bands) : [];
  const flaggedBands = new Set(findings.map((f) => FINDING_BAND[f]));
  const stereoKind = stereo ? stereoVerdict(stereo.correlation) : null;
  const stereoSeverity: Severity = stereoKind === "healthy" ? "ok" : stereoKind === "phase" ? "danger" : "warn";

  const streaming = targetVerdict(integrated, LOUDNESS_TARGETS[0].lufs);
  const chips: SummaryChip[] = [
    {
      id: "loudness",
      label: "analysis.chip.loudness",
      severity: streaming.kind === "on" ? "ok" : "warn",
      message: t(`analysis.sum.loudness.${streaming.kind}` as MessageKey, { db: streaming.db.toFixed(1) }),
    },
    {
      id: "peak",
      label: "analysis.chip.peak",
      severity: sevOfPeak(peakVerdict),
      message: t(`analysis.sum.peak.${peakVerdict}` as MessageKey),
    },
  ];
  if (spectrum) {
    chips.push({
      id: "balance",
      label: "analysis.chip.balance",
      severity: findings.length === 0 ? "ok" : "warn",
      message: t(`analysis.sum.balance.${findings[0] ?? "ok"}` as MessageKey),
    });
  }
  if (stereo && stereoKind) {
    chips.push({
      id: "stereo",
      label: "analysis.chip.stereo",
      severity: stereoSeverity,
      message: t(`analysis.sum.stereo.${stereoKind}` as MessageKey),
    });
  }
  if (analysis.diagnostics) chips.push({
    id: "clipping",
    label: "analysis.chip.clipping",
    severity: clipping.length === 0 ? "ok" : "danger",
    message: clipping.length === 0
      ? t("analysis.sum.clipping.none")
      : t("analysis.sum.clipping.found", { count: clipping.length }),
  });

  const values: Record<SummaryChip["id"], string> = {
    loudness: `${formatDb(integrated)} LUFS`,
    peak: `${formatDb(loudness.true_peak_dbtp)} dBTP`,
    balance: spectrum ? `${formatDb(Math.min(...Object.values(spectrum.bands)), 0)} / ${formatDb(Math.max(...Object.values(spectrum.bands)), 0)} dB` : "",
    stereo: stereo ? stereo.correlation.toFixed(2) : "",
    clipping: String(clipping.length),
  };
  const details = {
    loudness: <>      <div className="analysis-card">
        <h3>{t("analysis.loudness")}</h3>
        <LufsGauge integrated={integrated} />
        <dl className="analysis-stats">
          <div><dt>{t("analysis.integrated")}</dt><dd>{formatDb(integrated)}<small>LUFS</small></dd></div>
          <div><dt>{t("analysis.shortTermMax")}</dt><dd>{formatDb(loudness.max_short_term_lufs)}<small>LUFS</small></dd></div>
          <div>
            <dt>{t("analysis.truePeak")}</dt>
            <dd className={`sev-${peakVerdict}`}>{formatDb(loudness.true_peak_dbtp)}<small>dBTP</small></dd>
          </div>
          <div><dt>{t("analysis.plr")}</dt><dd>{formatDb(plr)}<small>dB</small></dd></div>
          {spectrum && (
            <div><dt>{t("analysis.crest")}</dt><dd>{formatDb(spectrum.crest_factor_db)}<small>dB</small></dd></div>
          )}
        </dl>
        <ul className="analysis-notes">
          <li className="sev-info">{t(`analysis.dynamics.${dynamics}` as MessageKey, { plr: formatDb(plr) })}</li>
        </ul>
      </div>

      <div className="analysis-card">
        <h3>{t("analysis.targets")}</h3>
        <ul className="analysis-targets">
          {LOUDNESS_TARGETS.map((target) => {
            const verdict = targetVerdict(integrated, target.lufs);
            const severity: Severity = verdict.kind === "on" ? "ok" : "warn";
            return (
              <li key={target.id} className={`sev-${severity}`} data-target={target.id}>
                <div className="analysis-target-head">
                  <strong>{t(`analysis.target.${target.id}` as MessageKey)}</strong>
                  <span>{target.lufs} LUFS</span>
                </div>
                <p>{t(`analysis.verdict.${verdict.kind}` as MessageKey, { db: verdict.db.toFixed(1) })}</p>
              </li>
            );
          })}
        </ul>
      </div>

</>,
    peak: <>
      <TruePeakBar dbtp={loudness.true_peak_dbtp} verdict={peakVerdict} />
      <p>{t(`analysis.truePeak.${peakVerdict}` as MessageKey, { ceiling: TRUE_PEAK_CEILING_DBTP })}</p>
    </>,
    balance: <ul className="analysis-notes">{findings.map(finding => <li key={finding}>{t(`analysis.balance.${finding}` as MessageKey)}</li>)}</ul>,
    stereo: stereoKind && <p>{t(`analysis.stereo.${stereoKind}` as MessageKey)}</p>,
    clipping: <div className="analysis-card">
        <h3>{t("analysis.clipping")}</h3>
        <ClipTimeline
          clips={clipping}
          totalFrames={analysis.frames || result.range.end_sample - result.range.start_sample}
          startSeconds={startSeconds}
          lengthSeconds={lengthSeconds}
        />
        {clipping.length === 0 ? (
          <p className="sev-ok">{t("analysis.clipping.none")}</p>
        ) : (
          <>
            <p className="sev-danger">{t("analysis.clipping.found", { count: clipping.length })}</p>
            <ul className="analysis-clips">
              {clipping.slice(0, MAX_CLIP_ROWS).map((range) => (
                <li key={range.start_frame}>
                  {formatClock(startSeconds + range.start_frame / sampleRate)}
                  {onLocate && <button type="button" className="secondary" onClick={() => onLocate(result.range.start_sample + range.start_frame, result.range.start_sample + range.end_frame)}>{t("partF.locate")}</button>}
              </li>
              ))}
            </ul>
          </>
        )}
      </div>,
  };

  return (
    <div className="analysis-results">
      <div className="analysis-hero">
        <div><strong>{formatDb(integrated)}</strong><span>{t("analysis.integrated")} · LUFS</span></div>
        <div><span>{t("analysis.targetShort.streaming")} {LOUDNESS_TARGETS[0].lufs} LUFS</span>
          <span>{t("analysis.shortTermMax")} {formatDb(loudness.max_short_term_lufs)} · {t("analysis.chip.peak")} {formatDb(loudness.true_peak_dbtp)}</span></div>
      </div>
      {metadata}
      {result.truncated && <div className="analysis-banner warn">{t("analysis.truncated")}</div>}
      {result.fidelity.status !== "full" && <div className="analysis-banner warn">{t("analysis.degraded")}</div>}
      <LoudnessTrend result={result} sections={sections ?? []} target={LOUDNESS_TARGETS[0].lufs} onPlay={onPlaySection} />
      <ul className="analysis-checks" aria-label={t("analysis.summary")}>
        {chips.map(chip => (
          <li key={chip.id} data-chip={chip.id} data-severity={chip.severity}>
            <button type="button" className="analysis-check" aria-expanded={openCheck === chip.id} aria-controls={`analysis-check-${chip.id}`} onClick={() => setOpenCheck(openCheck === chip.id ? null : chip.id)}>
              <span className={`sev-${chip.severity}`} aria-label={chip.message}>{CHIP_GLYPH[chip.severity]}</span>
              <strong>{t(chip.label)}</strong><span className="analysis-check-value">{values[chip.id]}</span>
            </button>
            <div className="analysis-check-details" id={`analysis-check-${chip.id}`} hidden={openCheck !== chip.id}>
              <p>{chip.message}</p>{details[chip.id]}
            </div>
          </li>
        ))}
      </ul>
      <div className="analysis-charts">
      {spectrum && (
        <div className="analysis-card">
          <h3>{t("analysis.spectrum")}</h3>
          <SpectrumChart bands={spectrum.bands} flagged={flaggedBands} />
          <p className="analysis-meta">{t("analysis.centroid", { hz: Math.round(spectrum.centroid_hz) })}</p>
          <ul className="analysis-notes">
            {findings.length === 0 && <li className="sev-ok">{t("analysis.balance.ok")}</li>}
            {findings.map((finding) => (
              <li key={finding} className="sev-warn">{t(`analysis.balance.${finding}` as MessageKey)}</li>
            ))}
          </ul>
        </div>
      )}

      {stereo && stereoKind && (
        <div className="analysis-card">
          <h3>{t("analysis.stereo")}</h3>
          <CorrelationMeter correlation={stereo.correlation} severity={stereoSeverity} />
          <dl className="analysis-stats">
            <div><dt>{t("analysis.correlation")}</dt><dd>{stereo.correlation.toFixed(2)}</dd></div>
            <div><dt>{t("analysis.width")}</dt><dd>{stereo.width_db === null ? "—" : formatDb(stereo.width_db)}<small>dB</small></dd></div>
          </dl>
          <ul className="analysis-notes">
            <li className={`sev-${stereoSeverity}`}>{t(`analysis.stereo.${stereoKind}` as MessageKey)}</li>
          </ul>
        </div>
      )}

      </div>
    </div>
  );
}

function LufsGauge({ integrated }: { integrated: number }) {
  const { t } = useI18n();
  const x = sx(integrated, LUFS_MIN, LUFS_MAX);
  const ticks = [-30, -25, -20, -15, -10, -5];
  const nearest = LOUDNESS_TARGETS.reduce((a, b) =>
    Math.abs(a.lufs - integrated) <= Math.abs(b.lufs - integrated) ? a : b);
  const onTarget = targetVerdict(integrated, nearest.lufs).kind === "on";
  return (
    <svg
      className="analysis-gauge"
      viewBox={`0 0 ${W} 74`}
      role="meter"
      aria-label={t("analysis.gauge.lufs")}
      aria-valuemin={LUFS_MIN}
      aria-valuemax={LUFS_MAX}
      aria-valuenow={Math.round(clamp(integrated, LUFS_MIN, LUFS_MAX) * 10) / 10}
      aria-valuetext={`${formatDb(integrated)} LUFS`}
    >
      <rect x={PAD} y={30} width={W - PAD * 2} height={10} rx={5} className="g-track" />
      {LOUDNESS_TARGETS.map((target) => (
        <rect
          key={`band-${target.id}`}
          x={sx(target.lufs - 1, LUFS_MIN, LUFS_MAX)}
          y={30}
          width={sx(target.lufs + 1, LUFS_MIN, LUFS_MAX) - sx(target.lufs - 1, LUFS_MIN, LUFS_MAX)}
          height={10}
          className="g-zone"
        />
      ))}
      {ticks.map((tick) => (
        <g key={tick}>
          <line x1={sx(tick, LUFS_MIN, LUFS_MAX)} x2={sx(tick, LUFS_MIN, LUFS_MAX)} y1={40} y2={45} className="g-tick" />
          <text x={sx(tick, LUFS_MIN, LUFS_MAX)} y={56} textAnchor="middle" className="g-label">{tick}</text>
        </g>
      ))}
      {LOUDNESS_TARGETS.map((target, i) => (
        <g key={target.id} data-target-tick={target.id}>
          <line x1={sx(target.lufs, LUFS_MIN, LUFS_MAX)} x2={sx(target.lufs, LUFS_MIN, LUFS_MAX)} y1={i % 2 === 0 ? 16 : 22} y2={40} className="g-target" />
          <text x={sx(target.lufs, LUFS_MIN, LUFS_MAX)} y={i % 2 === 0 ? 12 : 69} textAnchor="middle" className="g-label g-target-label">
            {t(`analysis.targetShort.${target.id}` as MessageKey)}
          </text>
        </g>
      ))}
      <path d={`M ${x - 6} 20 L ${x + 6} 20 L ${x} 32 Z`} className={`g-marker ${onTarget ? "ok" : "warn"}`} />
      <line x1={x} x2={x} y1={30} y2={40} className={`g-marker-line ${onTarget ? "ok" : "warn"}`} />
    </svg>
  );
}

function TruePeakBar({ dbtp, verdict }: { dbtp: number; verdict: "danger" | "warn" | "ok" }) {
  const { t } = useI18n();
  const x = sx(dbtp, TP_MIN, TP_MAX);
  return (
    <svg
      className="analysis-gauge analysis-peakbar"
      viewBox={`0 0 ${W} 46`}
      role="meter"
      aria-label={t("analysis.gauge.truePeak")}
      aria-valuemin={TP_MIN}
      aria-valuemax={TP_MAX}
      aria-valuenow={Math.round(clamp(dbtp, TP_MIN, TP_MAX) * 10) / 10}
      aria-valuetext={`${formatDb(dbtp)} dBTP`}
    >
      <rect x={PAD} y={8} width={W - PAD * 2} height={10} rx={5} className="g-track" />
      <rect x={sx(TRUE_PEAK_CEILING_DBTP, TP_MIN, TP_MAX)} y={8} width={sx(0, TP_MIN, TP_MAX) - sx(TRUE_PEAK_CEILING_DBTP, TP_MIN, TP_MAX)} height={10} className="g-zone-warn" />
      <rect x={sx(0, TP_MIN, TP_MAX)} y={8} width={W - PAD - sx(0, TP_MIN, TP_MAX)} height={10} className="g-zone-danger" />
      <rect x={PAD} y={8} width={Math.max(0, x - PAD)} height={10} rx={5} className={`g-fill ${verdict}`} />
      <line x1={sx(TRUE_PEAK_CEILING_DBTP, TP_MIN, TP_MAX)} x2={sx(TRUE_PEAK_CEILING_DBTP, TP_MIN, TP_MAX)} y1={4} y2={22} className="g-target" />
      <line x1={sx(0, TP_MIN, TP_MAX)} x2={sx(0, TP_MIN, TP_MAX)} y1={4} y2={22} className="g-ceiling" />
      <text x={sx(TRUE_PEAK_CEILING_DBTP, TP_MIN, TP_MAX)} y={36} textAnchor="middle" className="g-label">{TRUE_PEAK_CEILING_DBTP}</text>
      <text x={sx(0, TP_MIN, TP_MAX)} y={36} textAnchor="middle" className="g-label">0</text>
      <text x={PAD} y={36} className="g-label">{TP_MIN} dBTP</text>
    </svg>
  );
}

function SpectrumChart({
  bands,
  flagged,
}: {
  bands: Record<(typeof BAND_KEYS)[number][0], number> & Record<string, number>;
  flagged: Set<string>;
}) {
  const { t } = useI18n();
  const chartH = 90;
  const top = 16;
  const slot = (W - PAD * 2) / BAND_KEYS.length;
  const barW = slot * 0.56;
  const midValue = bands.mid_db;
  const yOf = (db: number) =>
    top + chartH - ((clamp(db, BAND_CHART_FLOOR_DB, 0) - BAND_CHART_FLOOR_DB) / -BAND_CHART_FLOOR_DB) * chartH;
  return (
    <svg
      className="analysis-spectrum"
      viewBox={`0 0 ${W} ${top + chartH + 34}`}
      role="group"
      aria-label={t("analysis.spectrum")}
    >
      {[0, -20, -40, -60].map((db) => (
        <g key={db}>
          <line x1={PAD} x2={W - PAD} y1={yOf(db)} y2={yOf(db)} className="g-grid" />
          <text x={W - PAD} y={yOf(db) - 2} textAnchor="end" className="g-label">{db}</text>
        </g>
      ))}
      {Number.isFinite(midValue) && (
        <rect
          x={PAD}
          y={yOf(midValue + 6)}
          width={W - PAD * 2}
          height={Math.max(0, yOf(midValue - 12) - yOf(midValue + 6))}
          className="g-reference"
        />
      )}
      {BAND_KEYS.map(([key, label], i) => {
        const value = bands[key];
        const cx = PAD + slot * i + slot / 2;
        const y = yOf(Number.isFinite(value) ? value : BAND_CHART_FLOOR_DB);
        const isFlagged = flagged.has(key);
        return (
          <g
            key={key}
            role="meter"
            aria-label={t(label)}
            aria-valuemin={BAND_CHART_FLOOR_DB}
            aria-valuemax={0}
            aria-valuenow={Number.isFinite(value) ? Math.round(value) : BAND_CHART_FLOOR_DB}
            aria-valuetext={`${formatDb(value)} dB${isFlagged ? ` (${t("analysis.chart.flagged")})` : ""}`}
            data-flagged={isFlagged ? "true" : undefined}
          >
            <rect x={cx - barW / 2} y={y} width={barW} height={Math.max(1, top + chartH - y)} rx={3} className={`g-bar${isFlagged ? " flagged" : ""}`} />
            <text x={cx} y={Math.max(10, y - 4)} textAnchor="middle" className={`g-value${isFlagged ? " flagged" : ""}`}>{formatDb(value, 0)}</text>
            <text x={cx} y={top + chartH + 14} textAnchor="middle" className="g-label g-band-label">{t(BAND_SHORT[key])}</text>
            <text x={cx} y={top + chartH + 27} textAnchor="middle" className="g-label">{BAND_FREQ[key]}</text>
          </g>
        );
      })}
    </svg>
  );
}

/** Language-neutral frequency ranges shown under each band label. */
const BAND_FREQ: Record<(typeof BAND_KEYS)[number][0], string> = {
  low_db: "–120 Hz",
  low_mid_db: "–500 Hz",
  mid_db: "–2 kHz",
  high_mid_db: "–6 kHz",
  high_db: "6 kHz+",
};

function CorrelationMeter({ correlation, severity }: { correlation: number; severity: Severity }) {
  const { t } = useI18n();
  const x = sx(correlation, -1, 1);
  const zone = (a: number, b: number, cls: string) => (
    <rect x={sx(a, -1, 1)} y={14} width={sx(b, -1, 1) - sx(a, -1, 1)} height={12} className={cls} />
  );
  return (
    <svg
      className="analysis-gauge"
      viewBox={`0 0 ${W} 58`}
      role="meter"
      aria-label={t("analysis.gauge.correlation")}
      aria-valuemin={-1}
      aria-valuemax={1}
      aria-valuenow={Math.round(clamp(correlation, -1, 1) * 100) / 100}
      aria-valuetext={correlation.toFixed(2)}
    >
      {zone(-1, 0, "g-zone-danger")}
      {zone(0, 0.3, "g-zone-warn")}
      {zone(0.3, 0.95, "g-zone-ok")}
      {zone(0.95, 1, "g-zone-warn")}
      <path d={`M ${x - 6} 6 L ${x + 6} 6 L ${x} 16 Z`} className={`g-marker ${severity}`} />
      <line x1={x} x2={x} y1={14} y2={26} className={`g-marker-line ${severity}`} />
      <text x={PAD} y={42} className="g-label">-1</text>
      <text x={sx(0, -1, 1)} y={42} textAnchor="middle" className="g-label">0</text>
      <text x={W - PAD} y={42} textAnchor="end" className="g-label">+1</text>
      <text x={sx(-0.5, -1, 1)} y={54} textAnchor="middle" className="g-label">{t("analysis.zone.phase")}</text>
      <text x={sx(0.15, -1, 1)} y={54} textAnchor="middle" className="g-label">{t("analysis.zone.wide")}</text>
      <text x={sx(0.65, -1, 1)} y={54} textAnchor="middle" className="g-label">{t("analysis.zone.healthy")}</text>
    </svg>
  );
}

function ClipTimeline({
  clips,
  totalFrames,
  startSeconds,
  lengthSeconds,
}: {
  clips: { start_frame: number; end_frame: number }[];
  totalFrames: number;
  startSeconds: number;
  lengthSeconds: number;
}) {
  const { t } = useI18n();
  const total = Math.max(1, totalFrames);
  return (
    <svg
      className="analysis-gauge analysis-cliptimeline"
      viewBox={`0 0 ${W} 40`}
      role="img"
      aria-label={clips.length === 0 ? t("analysis.clipping.none") : t("analysis.clipping.timelineLabel", { count: clips.length })}
    >
      <rect x={PAD} y={6} width={W - PAD * 2} height={14} rx={3} className={clips.length === 0 ? "g-zone-ok" : "g-track"} />
      {clips.map((clip) => (
        <rect
          key={clip.start_frame}
          x={sx((clip.start_frame / total) * 100, 0, 100) - 1}
          y={4}
          width={Math.max(3, ((clip.end_frame - clip.start_frame) / total) * (W - PAD * 2))}
          height={18}
          className="g-clip"
        />
      ))}
      <text x={PAD} y={36} className="g-label">{formatClock(startSeconds)}</text>
      <text x={W - PAD} y={36} textAnchor="end" className="g-label">{formatClock(startSeconds + lengthSeconds)}</text>
    </svg>
  );
}
