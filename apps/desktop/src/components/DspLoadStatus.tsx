import { useEffect, useId, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import type { BackendStatus } from "../types";
import { dspPercent, dspTone, type AudioRuntimeMetrics } from "./dspLoad";
import "./dsp-load.css";

const ms = (ns: number) => `${(ns / 1e6).toFixed(2)} ms`;
const bar = (value: number) => `${Math.min(100, Math.max(0, value))}%`;
const EMPTY = { metrics: null, previousCount: null, baseline: 0, latest: null };

export function DspLoadStatus({ backend, playing, onBufferSettings }: {
  backend?: BackendStatus;
  playing: boolean;
  onBufferSettings: () => void;
}) {
  const { t } = useI18n();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [snapshot, setSnapshot] = useState<{ metrics: AudioRuntimeMetrics | null; previousCount: number | null; baseline: number; latest: number | null }>(EMPTY);
  const running = backend?.state === "running";
  const rate = backend?.actual_sample_rate;
  const frames = backend?.actual_buffer_size;
  const budget = rate && frames && rate > 0 && frames > 0 ? frames * 1000 / rate : null;

  useEffect(() => {
    setSnapshot(EMPTY);
    if (!running) return;
    let disposed = false;
    let pending = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      if (disposed || pending || document.hidden) return;
      pending = true;
      try {
        const metrics = await invoke<AudioRuntimeMetrics | null>("get_audio_runtime_metrics");
        // A missing or malformed reading is "not measured", never a crash of the status bar.
        if (!metrics || typeof metrics.xrun_count !== "number") throw new Error("audio runtime metrics unavailable");
        if (!disposed) {
          const now = Date.now();
          setSnapshot(prev => {
            const previous = prev.previousCount;
            const rolledBack = previous !== null && metrics.xrun_count < previous;
            return {
              metrics,
              previousCount: metrics.xrun_count,
              baseline: rolledBack ? 0 : prev.baseline,
              latest: rolledBack ? null : previous !== null && metrics.xrun_count > previous ? now : prev.latest,
            };
          });
        }
      } catch {
        if (!disposed) setSnapshot(prev => ({ ...prev, metrics: null }));
      } finally {
        pending = false;
        if (!disposed && !document.hidden) timer = setTimeout(() => void poll(), 1000);
      }
    };
    const visibility = () => {
      clearTimeout(timer);
      if (!document.hidden) void poll();
    };
    document.addEventListener("visibilitychange", visibility);
    void poll();
    return () => {
      disposed = true;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", visibility);
    };
  }, [running, rate, frames]);

  useEffect(() => {
    if (!open) return;
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      event.preventDefault();
      setOpen(false);
      trigger.current?.focus();
    };
    document.addEventListener("pointerdown", dismiss);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", dismiss);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);

  const metrics = running ? snapshot.metrics : null;
  const xruns = metrics ? Math.max(0, metrics.xrun_count - snapshot.baseline) : null;
  const percent = playing && metrics ? dspPercent(metrics.callback_timing_kind, metrics.callback_p99_ns, budget) : null;
  const showTimes = metrics && metrics.callback_p99_ns > 0;
  const tone = dspTone(percent, xruns ?? 0);
  return <div className={`dsp-load dsp-load-${tone}`} ref={root}>
    <button type="button" ref={trigger} className={`dsp-load-trigger${!playing && tone !== "danger" ? " dsp-load-idle" : ""}`} aria-expanded={open} aria-controls={open ? id : undefined} onClick={() => setOpen(!open)}>
      DSP <span className="dsp-load-mini" aria-hidden="true"><i style={{ width: bar(percent ?? 0) }} /></span>
      <span className="dsp-load-value">{percent === null ? "—" : `${Math.round(percent)}%`}</span>
      {xruns !== null && <span className="dsp-load-xruns">· {t("loadV5.xrunShort", { count: xruns })}</span>}
    </button>
    {open && <section id={id} className="dsp-load-panel" aria-labelledby={`${id}-title`}>
      <strong id={`${id}-title`}>{t("loadV5.title")}</strong>
      <div className="dsp-load-budget">{t("loadV5.budget")}: {budget === null ? "—" : `${budget.toFixed(2)} ms (${frames} / ${(rate ?? 0) / 1000} kHz)`}</div>
      {showTimes && <div className="dsp-load-times">
        {metrics.callback_timing_kind === "ProcessingDuration" && budget !== null && <div className="dsp-load-band" aria-hidden="true">
          <i style={{ width: bar(metrics.callback_p99_ns / (budget * 10_000)) }} />
          <i style={{ width: bar(metrics.callback_median_ns / (budget * 10_000)) }} />
          <b style={{ left: bar(metrics.callback_worst_ns / (budget * 10_000)) }} />
        </div>}
        <span>{t("loadV5.median")} {ms(metrics.callback_median_ns)} · P99 {ms(metrics.callback_p99_ns)} · {t("loadV5.max")} {ms(metrics.callback_worst_ns)}</span>
      </div>}
      <dl>
        <div><dt>{t("loadV5.xruns")}</dt><dd className="dsp-load-xruns">{xruns ?? "—"}</dd></div>
        <div><dt>{t("loadV5.lastXrun")}</dt><dd>{snapshot.latest === null ? "—" : new Date(snapshot.latest).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })}</dd></div>
        <div><dt>{t("loadV5.kind")}</dt><dd>{!showTimes ? "—" : t(metrics.callback_timing_kind === "ArrivalInterval" ? "loadV5.arrival" : "loadV5.processing")}</dd></div>
      </dl>
      <div className="dsp-load-actions">
        <button type="button" disabled={!xruns} onClick={() => setSnapshot(prev => prev.metrics ? { ...prev, baseline: prev.metrics.xrun_count, latest: null } : prev)}>{t("loadV5.reset")}</button>
        <button type="button" onClick={() => { setOpen(false); onBufferSettings(); }}>{t("loadV5.buffer")}</button>
      </div>
    </section>}
  </div>;
}
