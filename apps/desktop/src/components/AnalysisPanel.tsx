import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import { useMeteringStore } from "../meteringStore";
import type { ProjectAnalysisResult } from "../types";
import {
  BAND_FLOOR_DB,
  LOUDNESS_TARGETS,
  TRUE_PEAK_CEILING_DBTP,
  balanceFindings,
  dynamicsVerdict,
  formatClock,
  formatDb,
  hasSignal,
  linearToDb,
  plrDb,
  stereoVerdict,
  targetVerdict,
  truePeakVerdict,
  type Severity,
} from "../analysisModel";

export interface AnalysisPanelTrack {
  track_id: string;
  name: string;
  kind: string;
}

export interface AnalysisPanelProps {
  /** Current project revision; a different revision than the analysed one marks the result stale. */
  revision: number;
  /** Loop region in samples, when the transport has one. */
  loop: { enabled: boolean; start: number; end: number } | null;
  tracks: AnalysisPanelTrack[];
}

type Scope = "project" | "loop";
type Status = "idle" | "loading" | "done" | "error";

const BAND_KEYS = [
  ["low_db", "analysis.bandLow"],
  ["low_mid_db", "analysis.bandLowMid"],
  ["mid_db", "analysis.bandMid"],
  ["high_mid_db", "analysis.bandHighMid"],
  ["high_db", "analysis.bandHigh"],
] as const satisfies readonly (readonly [string, MessageKey])[];

const MAX_CLIP_ROWS = 5;

/** Context-panel "Analysis" tab: offline mix analysis with delivery-target guidance and live track peaks. */
export function AnalysisPanel({ revision, loop, tracks }: AnalysisPanelProps) {
  const { t } = useI18n();
  const loopUsable = Boolean(loop && loop.enabled && loop.end > loop.start);
  const [scope, setScope] = useState<Scope>("project");
  const [status, setStatus] = useState<Status>("idle");
  const [result, setResult] = useState<ProjectAnalysisResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const requestId = useRef(0);

  const effectiveScope: Scope = scope === "loop" && loopUsable ? "loop" : "project";

  const analyze = useCallback(async () => {
    const id = ++requestId.current;
    setStatus("loading");
    setError(null);
    const range = effectiveScope === "loop" && loop
      ? { start_sample: loop.start, end_sample: loop.end }
      : null;
    try {
      const next = await invoke<ProjectAnalysisResult>("analyze_project", { range });
      if (id !== requestId.current) return;
      setResult(next);
      setStatus("done");
    } catch (err) {
      if (id !== requestId.current) return;
      setError(String(err));
      setStatus("error");
    }
  }, [effectiveScope, loop]);

  useEffect(() => () => {
    requestId.current += 1;
  }, []);

  const stale = status === "done" && result !== null && result.revision !== revision;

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
            onClick={() => setScope("project")}
          >
            {t("analysis.scopeProject")}
          </button>
          <button
            type="button"
            className={effectiveScope === "loop" ? "active" : ""}
            aria-pressed={effectiveScope === "loop"}
            disabled={!loopUsable}
            title={loopUsable ? undefined : t("analysis.scopeLoopDisabled")}
            onClick={() => setScope("loop")}
          >
            {t("analysis.scopeLoop")}
          </button>
        </div>
        <button
          type="button"
          className="analysis-run"
          disabled={status === "loading"}
          onClick={() => void analyze()}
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
      {stale && (
        <div className="analysis-banner warn" role="status">
          {t("analysis.stale")}
        </div>
      )}
      {status === "idle" && !result && <p className="analysis-empty">{t("analysis.empty")}</p>}

      {result && <AnalysisResults result={result} />}

      <TrackPeaks tracks={tracks} />
    </section>
  );
}

function AnalysisResults({ result }: { result: ProjectAnalysisResult }) {
  const { t } = useI18n();
  const { analysis, stereo } = result;
  const sampleRate = analysis.sample_rate || 48_000;
  const loudness = analysis.loudness;
  const spectrum = analysis.spectrum;
  const clipping = analysis.diagnostics?.clipping ?? [];
  const startSeconds = result.range.start_sample / sampleRate;
  const lengthSeconds = (result.range.end_sample - result.range.start_sample) / sampleRate;

  if (!hasSignal(result) || !loudness) {
    return (
      <div className="analysis-results">
        <p className="analysis-meta">{t("analysis.measured", {
          from: formatClock(startSeconds),
          length: formatClock(lengthSeconds),
        })}</p>
        <div className="analysis-banner info" role="status">{t("analysis.silent")}</div>
      </div>
    );
  }

  const integrated = loudness.integrated_lufs as number;
  const peakVerdict = truePeakVerdict(loudness.true_peak_dbtp);
  const plr = plrDb(integrated, loudness.true_peak_dbtp);
  const dynamics = dynamicsVerdict(plr);
  const findings = spectrum ? balanceFindings(spectrum.bands) : [];

  return (
    <div className="analysis-results">
      <p className="analysis-meta">{t("analysis.measured", {
        from: formatClock(startSeconds),
        length: formatClock(lengthSeconds),
      })}</p>
      {result.truncated && <div className="analysis-banner warn">{t("analysis.truncated")}</div>}
      {result.fidelity.status !== "full" && (
        <div className="analysis-banner warn">{t("analysis.degraded")}</div>
      )}

      <div className="analysis-card">
        <h3>{t("analysis.loudness")}</h3>
        <dl className="analysis-stats">
          <div><dt>{t("analysis.integrated")}</dt><dd>{formatDb(integrated)}<small>LUFS</small></dd></div>
          <div><dt>{t("analysis.shortTermMax")}</dt><dd>{formatDb(loudness.max_short_term_lufs)}<small>LUFS</small></dd></div>
          <div>
            <dt>{t("analysis.truePeak")}</dt>
            <dd className={`sev-${peakVerdict === "ok" ? "ok" : peakVerdict}`}>{formatDb(loudness.true_peak_dbtp)}<small>dBTP</small></dd>
          </div>
          <div><dt>{t("analysis.plr")}</dt><dd>{formatDb(plr)}<small>dB</small></dd></div>
          {spectrum && (
            <div><dt>{t("analysis.crest")}</dt><dd>{formatDb(spectrum.crest_factor_db)}<small>dB</small></dd></div>
          )}
        </dl>
        <ul className="analysis-notes">
          <li className={`sev-${peakVerdict}`}>{t(`analysis.truePeak.${peakVerdict}` as MessageKey, { ceiling: TRUE_PEAK_CEILING_DBTP })}</li>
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

      {spectrum && (
        <div className="analysis-card">
          <h3>{t("analysis.spectrum")}</h3>
          <ul className="analysis-bands">
            {BAND_KEYS.map(([key, label]) => {
              const value = spectrum.bands[key];
              const pct = Math.max(0, Math.min(100, ((value - BAND_FLOOR_DB) / -BAND_FLOOR_DB) * 100));
              return (
                <li key={key}>
                  <span>{t(label)}</span>
                  <div
                    className="analysis-band-bar"
                    role="meter"
                    aria-label={t(label)}
                    aria-valuemin={BAND_FLOOR_DB}
                    aria-valuemax={0}
                    aria-valuenow={Number.isFinite(value) ? Math.round(value) : BAND_FLOOR_DB}
                  >
                    <div style={{ width: `${pct}%` }} />
                  </div>
                  <span className="analysis-band-value">{formatDb(value)}</span>
                </li>
              );
            })}
          </ul>
          <p className="analysis-meta">{t("analysis.centroid", { hz: Math.round(spectrum.centroid_hz) })}</p>
          <ul className="analysis-notes">
            {findings.length === 0 && <li className="sev-ok">{t("analysis.balance.ok")}</li>}
            {findings.map((finding) => (
              <li key={finding} className="sev-warn">{t(`analysis.balance.${finding}` as MessageKey)}</li>
            ))}
          </ul>
        </div>
      )}

      {stereo && (
        <div className="analysis-card">
          <h3>{t("analysis.stereo")}</h3>
          <dl className="analysis-stats">
            <div><dt>{t("analysis.correlation")}</dt><dd>{stereo.correlation.toFixed(2)}</dd></div>
            <div><dt>{t("analysis.width")}</dt><dd>{stereo.width_db === null ? "—" : formatDb(stereo.width_db)}<small>dB</small></dd></div>
          </dl>
          <ul className="analysis-notes">
            <li className={`sev-${stereoVerdict(stereo.correlation) === "healthy" ? "ok" : stereoVerdict(stereo.correlation) === "phase" ? "danger" : "warn"}`}>
              {t(`analysis.stereo.${stereoVerdict(stereo.correlation)}` as MessageKey)}
            </li>
          </ul>
        </div>
      )}

      <div className="analysis-card">
        <h3>{t("analysis.clipping")}</h3>
        {clipping.length === 0 ? (
          <p className="sev-ok">{t("analysis.clipping.none")}</p>
        ) : (
          <>
            <p className="sev-danger">{t("analysis.clipping.found", { count: clipping.length })}</p>
            <ul className="analysis-clips">
              {clipping.slice(0, MAX_CLIP_ROWS).map((range) => (
                <li key={range.start_frame}>
                  {formatClock(startSeconds + range.start_frame / sampleRate)}
                </li>
              ))}
            </ul>
          </>
        )}
      </div>
    </div>
  );
}

/** Live per-track peak hold fed by the metering store; resets on demand. */
function TrackPeaks({ tracks }: { tracks: AnalysisPanelTrack[] }) {
  const { t } = useI18n();
  const metering = useMeteringStore().tracks;
  const [peaks, setPeaks] = useState<Record<string, number>>({});

  useEffect(() => {
    setPeaks((current) => {
      let next = current;
      for (const [id, [l, r]] of Object.entries(metering)) {
        const peak = Math.max(l, r);
        if (peak > (current[id] ?? 0)) {
          if (next === current) next = { ...current };
          next[id] = peak;
        }
      }
      return next;
    });
  }, [metering]);

  const rows = tracks
    .filter((track) => track.kind !== "master")
    .map((track) => ({ ...track, db: linearToDb(peaks[track.track_id] ?? 0) }))
    .sort((a, b) => b.db - a.db);

  return (
    <div className="analysis-card analysis-track-peaks">
      <div className="analysis-card-head">
        <h3>{t("analysis.trackPeaks")}</h3>
        <button type="button" className="secondary" onClick={() => setPeaks({})}>
          {t("analysis.trackPeaksReset")}
        </button>
      </div>
      {rows.length === 0 ? (
        <p className="analysis-empty">{t("analysis.trackPeaksNone")}</p>
      ) : (
        <ul>
          {rows.map((row) => (
            <li key={row.track_id} className={row.db >= -1 ? "sev-danger" : row.db >= -6 ? "sev-warn" : ""}>
              <span>{row.name}</span>
              <span>{Number.isFinite(row.db) ? `${row.db.toFixed(1)} dBFS` : t("analysis.trackPeaksIdle")}</span>
            </li>
          ))}
        </ul>
      )}
      <p className="analysis-meta">{t("analysis.trackPeaksHint")}</p>
    </div>
  );
}
