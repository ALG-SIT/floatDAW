import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "./Icon";
import { invoke } from "@tauri-apps/api/core";
import { GENRE_CANDIDATES, MOOD_CANDIDATES, acousticSummary, acousticDetail, type AcousticCandidates, KEY_NAMES, musicalSummary, type MusicalMetadata, type SampleFilters, type SampleKind } from "../sampleMetadata";
import { useI18n } from "../i18n";
import type { LoopEntry } from "../types";
import "./loop-library-ux.css";

export interface LoopLibraryProps {
  entries: LoopEntry[];
  query: string;
  playingPreview: string | null;
  onPreview(path: string): void;
  onImport(path: string): void;
  semanticResults?: SemanticLoopResult[];
  onSemanticSearch?(query: string): void;
  semanticSearchBusy?: boolean;
  semanticSearchPending?: boolean;
  semanticSearchNotice?: string;
  onPollIndex?(): Promise<LoopLibraryIndexStatus>;
  indexStatus?: LoopLibraryIndexStatus | null;
  refreshIndexBusy?: boolean;
}

export interface LoopLibraryIndexStatus {
  indexing: boolean;
  total: number;
  embedded: number;
  last_error: string | null;
  retry_pending: boolean;
  retry_after_seconds?: number | null;
  /** Counts against every loop in the registered folders. */
  vectorization?: { total: number; processed: number; embedded: number; failed: number };
}

export interface SemanticLoopResult extends LoopEntry {
  score: number;
  semantic: boolean;
  analysis: { description?: string; musical?: MusicalMetadata; acoustic_candidates?: AcousticCandidates } | null;
}

const PAGE_SIZE = 50;
/** Re-run the current query this often while new loops are being vectorized. */
const INDEXING_SEARCH_INTERVAL_MS = 10_000;
const INDEXING_STATUS_INTERVAL_MS = 2_000;
const IDLE_STATUS_INTERVAL_MS = 30_000;

export function LoopLibrary({
  entries,
  query,
  playingPreview,
  onPreview,
  onImport,
  semanticResults,
  onSemanticSearch,
  semanticSearchBusy = false,
  semanticSearchPending = false,
  semanticSearchNotice,
  onPollIndex,
  indexStatus,
  refreshIndexBusy = false,
}: LoopLibraryProps) {
  const { t } = useI18n();
  const [genre, setGenre] = useState("");
  const [mood, setMood] = useState("");
  const [sampleKind, setSampleKind] = useState<SampleKind | "">("");
  const [bpmMin, setBpmMin] = useState("");
  const [bpmMax, setBpmMax] = useState("");
  const [keyTonic, setKeyTonic] = useState("");
  const [keyMode, setKeyMode] = useState<"" | "major" | "minor">("");
  const filters = useMemo<SampleFilters>(() => ({
    ...(genre ? { genre } : {}),
    ...(mood ? { mood } : {}),
    ...(sampleKind ? { sample_kind: sampleKind } : {}),
    ...(bpmMin ? { bpm_min: Number(bpmMin) } : {}),
    ...(bpmMax ? { bpm_max: Number(bpmMax) } : {}),
    ...(keyTonic ? { key_tonic: Number(keyTonic) } : {}),
    ...(keyMode ? { key_mode: keyMode } : {}),
  }), [sampleKind, bpmMin, bpmMax, keyTonic, keyMode, genre, mood]);
  const hasFilters = Object.keys(filters).length > 0;
  const filterRequestKey = JSON.stringify([query.trim(), filters]);
  const [filterResponse, setFilterResponse] = useState<{ key: string; results: SemanticLoopResult[] } | null>(null);
  const [filterError, setFilterError] = useState<string | null>(null);
  const [filterBusy, setFilterBusy] = useState(false);
  const filteredResults = filterResponse?.key === filterRequestKey ? filterResponse.results : [];
  // Own the structured IPC request here so old App callback clients remain unchanged.
  // Cancellation fences late results when query/filter changes or the component unmounts.
  useEffect(() => {
    if (!hasFilters) { setFilterBusy(false); setFilterError(null); return; }
    let cancelled = false;
    setFilterResponse(null);
    let timeout: number;
    const search = async () => {
      setFilterBusy(true);
      setFilterError(null);
      try {
        const response = await invoke<{ results: SemanticLoopResult[] }>("search_loop_library", { query: query.trim(), limit: 100, filters });
        if (!cancelled) setFilterResponse({ key: filterRequestKey, results: response.results });
      } catch {
        if (!cancelled) { setFilterResponse(null); setFilterError("Musical search unavailable. Check BPM range (40–300) and index status."); }
      } finally {
        if (!cancelled) {
          setFilterBusy(false);
          if (indexStatus?.indexing) timeout = window.setTimeout(() => void search(), INDEXING_SEARCH_INTERVAL_MS);
        }
      }
    };
    timeout = window.setTimeout(() => void search(), 300);
    return () => { cancelled = true; window.clearTimeout(timeout); };
  }, [hasFilters, filterRequestKey, filters, query, indexStatus?.indexing, entries]);
  const trimmedQuery = query.trim();
  const normalizedQuery = trimmedQuery.toLowerCase();
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);
  const [loadGenerationVersion, setLoadGenerationVersion] = useState(0);
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const paginationKey = hasFilters ? filterRequestKey : normalizedQuery;
  const previousQueryRef = useRef(paginationKey);
  const loadGenerationRef = useRef(0);
  const loadQueuedRef = useRef(false);

  if (previousQueryRef.current !== paginationKey) {
    previousQueryRef.current = paginationKey;
    loadGenerationRef.current += 1;
    loadQueuedRef.current = false;
    setVisibleCount(PAGE_SIZE);
  }

  // Every query is searched by sound as well as by name. Name matches show
  // at once; the sound ranking replaces them when it arrives.
  useEffect(() => {
    if (hasFilters || !onSemanticSearch || !trimmedQuery) return;
    const timeout = window.setTimeout(() => onSemanticSearch(trimmedQuery), 300);
    return () => window.clearTimeout(timeout);
  }, [onSemanticSearch, trimmedQuery, hasFilters]);

  // While loops are still being vectorized, refresh the ranking so newly
  // analyzed loops join the results. The query vector is cached server-side.
  useEffect(() => {
    if (hasFilters || !semanticSearchPending || semanticSearchBusy || !onSemanticSearch || !trimmedQuery) return;
    const timeout = window.setTimeout(() => onSemanticSearch(trimmedQuery), INDEXING_SEARCH_INTERVAL_MS);
    return () => window.clearTimeout(timeout);
  }, [onSemanticSearch, trimmedQuery, semanticSearchPending, semanticSearchBusy, semanticResults, hasFilters]);

  const indexing = indexStatus?.indexing === true;
  useEffect(() => {
    if (!onPollIndex) return;
    let cancelled = false;
    let timeout: number | null = null;
    const poll = async () => {
      let delay = IDLE_STATUS_INTERVAL_MS;
      try {
        const status = await onPollIndex();
        if (status.indexing) delay = INDEXING_STATUS_INTERVAL_MS;
      } catch {
        delay = INDEXING_STATUS_INTERVAL_MS;
      }
      if (!cancelled) timeout = window.setTimeout(() => void poll(), delay);
    };
    timeout = window.setTimeout(() => void poll(), 0);
    return () => {
      cancelled = true;
      if (timeout !== null) window.clearTimeout(timeout);
    };
  }, [onPollIndex, indexing]);

  const filteredEntries = useMemo(() => {
    if (hasFilters) return filteredResults;
    if (normalizedQuery && semanticResults) return semanticResults;
    if (!normalizedQuery) return entries;
    return entries.filter((loop) => {
      const matchName = loop.name.toLowerCase().includes(normalizedQuery);
      const matchPath = loop.path.toLowerCase().includes(normalizedQuery);
      const matchTags = loop.tags.some((tag) =>
        tag.toLowerCase().includes(normalizedQuery)
      );
      return matchName || matchPath || matchTags;
    });
  }, [entries, normalizedQuery, semanticResults, hasFilters, filteredResults]);
  const hasSelectedSemanticResults = hasFilters || (normalizedQuery !== "" && semanticResults !== undefined);
  const selectedResults = hasFilters ? filteredResults : semanticResults;
  const metadataById = new Map(selectedResults?.map(result => [result.id, result.analysis?.musical]));
  const progress = indexStatus?.vectorization;
  const progressPercent = progress && progress.total > 0
    ? Math.min(100, Math.floor((progress.processed / progress.total) * 100))
    : 0;
  const showIndexProgress = progress !== undefined && progress.total > 0 && indexStatus?.indexing === true;
  const showProgress = showIndexProgress || semanticSearchBusy || filterBusy;

  const shownCount = Math.min(visibleCount, filteredEntries.length);
  const hasMore = shownCount < filteredEntries.length;
  const renderGeneration = loadGenerationRef.current;
  const loadMore = useCallback(() => {
    if (renderGeneration !== loadGenerationRef.current) return;
    if (refreshIndexBusy || loadQueuedRef.current || visibleCount >= filteredEntries.length) return;
    loadQueuedRef.current = true;
    setVisibleCount((current) => {
      if (renderGeneration !== loadGenerationRef.current) return current;
      return Math.min(filteredEntries.length, current + PAGE_SIZE);
    });
  }, [filteredEntries.length, loadGenerationVersion, refreshIndexBusy, renderGeneration, visibleCount]);

  useEffect(() => {
    loadQueuedRef.current = false;
  }, [visibleCount]);

  useEffect(() => {
    if (scrollContainerRef.current) scrollContainerRef.current.scrollTop = 0;
  }, [paginationKey]);

  useEffect(() => {
    const container = scrollContainerRef.current;
    if (!container) return;
    const checkForMore = () => {
      // Hidden tabs and collapsed panes report zero height. Wait for a resize
      // or a later render instead of treating that as a scroll-end position.
      if (container.clientHeight <= 0 || refreshIndexBusy) return;
      const remaining = container.scrollHeight - container.scrollTop - container.clientHeight;
      if (remaining <= 96) loadMore();
    };
    container.addEventListener("scroll", checkForMore, { passive: true });
    window.addEventListener("resize", checkForMore);
    const resizeObserver = typeof ResizeObserver === "undefined"
      ? null
      : new ResizeObserver(checkForMore);
    resizeObserver?.observe(container);
    checkForMore();
    return () => {
      container.removeEventListener("scroll", checkForMore);
      window.removeEventListener("resize", checkForMore);
      resizeObserver?.disconnect();
    };
  }, [loadMore, refreshIndexBusy]);

  return (
    <div className="loop-library-shell">
      {showProgress && <div className="loop-library-progress" role="status" aria-live="polite">
        <span>{showIndexProgress && progress
          ? t("browser.vectorizationProgress", { processed: progress.processed, total: progress.total, percent: progressPercent })
          : t("browser.searchingLoops")}</span>
        {showIndexProgress && progress
          ? <progress max={progress.total} value={progress.processed} aria-label={t("browser.vectorizationLabel")} />
          : <progress aria-label={t("browser.searchingLoops")} />}
        {showIndexProgress && progress && progress.failed > 0 && <small>{t("browser.vectorizationFailed", { count: progress.failed })}</small>}
      </div>}
      <details className="loop-library-musical-filters">
        <summary>Musical filters · estimates</summary>
        <div className="loop-library-filter-fields">
          <label>Kind<select aria-label="Sample kind" value={sampleKind} onChange={e => { const value = e.target.value; if (value === "" || value === "loop" || value === "oneshot" || value === "unknown") setSampleKind(value); }}><option value="">Any</option><option value="loop">Loop?</option><option value="oneshot">One-shot?</option><option value="unknown">Unknown</option></select></label>
          <label>BPM ≥<input aria-label="Minimum BPM" type="number" min="40" max="300" value={bpmMin} onChange={e => setBpmMin(e.target.value)} /></label>
          <label>BPM ≤<input aria-label="Maximum BPM" type="number" min="40" max="300" value={bpmMax} onChange={e => setBpmMax(e.target.value)} /></label>
          <label>Key<select aria-label="Key tonic" value={keyTonic} onChange={e => setKeyTonic(e.target.value)}><option value="">Any</option>{KEY_NAMES.map((name, i) => <option key={i} value={i}>{name}</option>)}</select></label>
          <label>Mode<select aria-label="Key mode" value={keyMode} onChange={e => { const value = e.target.value; if (value === "" || value === "major" || value === "minor") setKeyMode(value); }}><option value="">Any</option><option value="major">Major</option><option value="minor">Minor</option></select></label>
          <label>Genre candidates<select aria-label="Genre candidates (audio embedding)" value={genre} onChange={e => setGenre(e.target.value)}><option value="">Any</option><option value="unknown">Unknown</option>{GENRE_CANDIDATES.map(label => <option key={label} value={label}>{label}?</option>)}</select></label>
          <label>Mood candidates<select aria-label="Mood candidates (audio embedding)" value={mood} onChange={e => setMood(e.target.value)}><option value="">Any</option><option value="unknown">Unknown</option>{MOOD_CANDIDATES.map(label => <option key={label} value={label}>{label}?</option>)}</select></label>
          <button type="button" onClick={() => { setGenre(""); setMood(""); setSampleKind(""); setBpmMin(""); setBpmMax(""); setKeyTonic(""); setKeyMode(""); }}>Reset</button>
        </div>
        <small>Genre/mood filters match uncalibrated audio_embedding candidates, not filename/path tags or proven facts. Unknown means unavailable or insufficient evidence, not absence. Matches any estimated candidate, including half/double tempo. Unknown values do not match BPM/key filters. Up to 100 results.</small>
      </details>
      {filterError && <small role="alert">{filterError}</small>}
      <div
        ref={scrollContainerRef}
        className="loop-library"
        role="region"
        aria-label={t("browser.loopLibrary")}
        aria-busy={semanticSearchBusy || filterBusy || refreshIndexBusy}
        tabIndex={0}
      >
        {!hasFilters && trimmedQuery && semanticSearchNotice && <small className="loop-library-search-notice" role="status">{semanticSearchNotice}</small>}
        {entries.length === 0 && !hasSelectedSemanticResults ? (
          <p className="loop-library-empty">
            {t("browser.manageFoldersInSettings")}
          </p>
        ) : filteredEntries.length === 0 ? (
          <p className="loop-library-empty loop-library-no-match">
            {t("browser.noMatches")}
          </p>
        ) : (
          <>
            {filteredEntries.slice(0, shownCount).map((loop) => (
              <article key={loop.id} className="loop-entry">
                <button
                  type="button"
                  aria-label={t("browser.previewLoop", { name: loop.name })}
                  onClick={() => onPreview(loop.path)}
                >
                  <Icon name={playingPreview === loop.path ? "stop" : "play"} />
                </button>
                <span title={loop.path}>
                  <strong>{loop.name}</strong>
                  <small>{(hasSelectedSemanticResults ? selectedResults?.find((result) => result.id === loop.id)?.analysis?.description : undefined) || loop.tags.join(" · ") || t("browser.audioLoop")}</small>
                  {(() => { const metadata = metadataById.get(loop.id); return metadata ? <small className="loop-entry-musical" title={`${metadata.sample_kind.basis} · ${metadata.key_basis}`}>{musicalSummary(metadata)}</small> : null; })()}
                  {hasSelectedSemanticResults && (() => { const tag = selectedResults?.find(result => result.id === loop.id)?.analysis?.acoustic_candidates; return <small className="loop-entry-acoustic" title={acousticDetail(tag)}>{acousticSummary(tag)}</small>; })()}
                </span>
                <button
                  type="button"
                  aria-label={t("browser.addLoop", { name: loop.name })}
                  onClick={() => onImport(loop.path)}
                >
                  <Icon name="plus" />
                </button>
              </article>
            ))}
            <p className="loop-library-load-status" role="status" aria-live="polite">
              {hasMore
                ? t("browser.loopShowingCount", { shown: shownCount, total: filteredEntries.length })
                : t("browser.loopAllLoaded", { count: filteredEntries.length })}
            </p>
          </>
        )}
      </div>
    </div>
  );
}

export default LoopLibrary;
