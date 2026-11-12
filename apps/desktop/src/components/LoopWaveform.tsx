import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

/** Peaks returned by `get_loop_waveform`, normalized to the file's own loudest sample. */
export interface LoopWaveformData {
  peaks: number[];
  rms: number[];
  duration_seconds: number;
  truncated?: boolean;
}

export const LOOP_WAVEFORM_BINS = 96;
const MAX_CACHED = 3000;
const MAX_ACTIVE_REQUESTS = 4;

// `null` marks a file the backend could not read, so scrolling past it does not retry.
const cache = new Map<string, LoopWaveformData | null>();
const listeners = new Map<string, Set<() => void>>();
type Job = { path: string; wanted: () => boolean };
const queue: Job[] = [];
const loading = new Set<string>();
let active = 0;

function remember(path: string, data: LoopWaveformData | null) {
  if (cache.size >= MAX_CACHED) cache.delete(cache.keys().next().value as string);
  cache.set(path, data);
  listeners.get(path)?.forEach(notify => notify());
}

function pump() {
  while (active < MAX_ACTIVE_REQUESTS && queue.length > 0) {
    // Most recently requested rows are the ones on screen now.
    const job = queue.pop()!;
    if (cache.has(job.path) || loading.has(job.path) || !job.wanted()) continue;
    active += 1;
    loading.add(job.path);
    invoke<LoopWaveformData>("get_loop_waveform", { path: job.path, bins: LOOP_WAVEFORM_BINS })
      .then(data => remember(job.path, Array.isArray(data?.peaks) ? data : null))
      .catch(() => remember(job.path, null))
      .finally(() => { active -= 1; loading.delete(job.path); pump(); });
  }
}

export function clearLoopWaveformCache() {
  cache.clear();
}

/** Loads peaks only while the row is near the viewport; idle rows cost nothing. */
function useLoopWaveform(path: string, element: HTMLElement | null) {
  const [, setVersion] = useState(0);
  useEffect(() => {
    if (!element || cache.has(path) || typeof IntersectionObserver === "undefined") return;
    let visible = false;
    const notify = () => setVersion(version => version + 1);
    const set = listeners.get(path) ?? new Set();
    set.add(notify);
    listeners.set(path, set);
    const observer = new IntersectionObserver(([entry]) => {
      visible = entry?.isIntersecting ?? false;
      if (visible && !cache.has(path)) { queue.push({ path, wanted: () => visible }); pump(); }
    }, { rootMargin: "160px 0px" });
    observer.observe(element);
    return () => {
      visible = false;
      observer.disconnect();
      set.delete(notify);
      if (set.size === 0) listeners.delete(path);
    };
  }, [path, element]);
  return cache.get(path);
}

/** Mirrored bar path in a 0..bins × 0..2 box; silent bins keep a hairline so rhythm stays readable. */
function barsPath(values: number[]): string {
  return values.map((value, index) => {
    const height = Math.max(0.03, Math.min(1, Number.isFinite(value) ? value : 0));
    return `M${index + 0.14} ${1 - height}h0.72v${height * 2}h-0.72z`;
  }).join("");
}

export function LoopWaveform({ path, playing, label, onActivate }: { path: string; playing: boolean; label: string; onActivate(): void }) {
  const [element, setElement] = useState<HTMLButtonElement | null>(null);
  const data = useLoopWaveform(path, element);
  const pathsRef = useRef<{ data: LoopWaveformData; peaks: string; rms: string } | null>(null);
  if (data && pathsRef.current?.data !== data) pathsRef.current = { data, peaks: barsPath(data.peaks), rms: barsPath(data.rms) };
  const paths = data ? pathsRef.current : null;
  const state = data === undefined ? "loading" : data === null ? "unavailable" : "ready";
  const duration = data?.duration_seconds ?? 0;
  return (
    <button
      ref={setElement}
      type="button"
      className={`loop-waveform is-${state}${playing ? " is-playing" : ""}`}
      aria-label={label}
      aria-pressed={playing}
      data-duration={duration > 0 ? duration.toFixed(2) : undefined}
      onClick={onActivate}
    >
      {paths && (
        <svg viewBox={`0 0 ${data!.peaks.length} 2`} preserveAspectRatio="none" aria-hidden="true" focusable="false">
          <path className="loop-waveform-peak" d={paths.peaks} />
          <path className="loop-waveform-rms" d={paths.rms} />
        </svg>
      )}
      {playing && duration > 0 && <span className="loop-waveform-playhead" style={{ animationDuration: `${duration}s` }} aria-hidden="true" />}
    </button>
  );
}
