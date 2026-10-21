import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "./Icon";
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
  analysis: { description?: string } | null;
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
  const trimmedQuery = query.trim();
  const normalizedQuery = trimmedQuery.toLowerCase();
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);
  const [loadGenerationVersion, setLoadGenerationVersion] = useState(0);
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const previousQueryRef = useRef(normalizedQuery);
  const loadGenerationRef = useRef(0);
  const loadQueuedRef = useRef(false);

  if (previousQueryRef.current !== normalizedQuery) {
    previousQueryRef.current = normalizedQuery;
    loadGenerationRef.current += 1;
    loadQueuedRef.current = false;
    setVisibleCount(PAGE_SIZE);
  }

  // Every query is searched by sound as well as by name. Name matches show
  // at once; the sound ranking replaces them when it arrives.
  useEffect(() => {
    if (!onSemanticSearch || !trimmedQuery) return;
    const timeout = window.setTimeout(() => onSemanticSearch(trimmedQuery), 300);
    return () => window.clearTimeout(timeout);
  }, [onSemanticSearch, trimmedQuery]);

  // While loops are still being vectorized, refresh the ranking so newly
  // analyzed loops join the results. The query vector is cached server-side.
  useEffect(() => {
    if (!semanticSearchPending || semanticSearchBusy || !onSemanticSearch || !trimmedQuery) return;
    const timeout = window.setTimeout(() => onSemanticSearch(trimmedQuery), INDEXING_SEARCH_INTERVAL_MS);
    return () => window.clearTimeout(timeout);
  }, [onSemanticSearch, trimmedQuery, semanticSearchPending, semanticSearchBusy, semanticResults]);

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
  }, [entries, normalizedQuery, semanticResults]);
  const hasSelectedSemanticResults = normalizedQuery !== "" && semanticResults !== undefined;
  const progress = indexStatus?.vectorization;
  const progressPercent = progress && progress.total > 0
    ? Math.min(100, Math.floor((progress.processed / progress.total) * 100))
    : 0;
  const showIndexProgress = progress !== undefined && progress.total > 0 && indexStatus?.indexing === true;
  const showProgress = showIndexProgress || semanticSearchBusy;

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
  }, [normalizedQuery]);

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
      <div
        ref={scrollContainerRef}
        className="loop-library"
        role="region"
        aria-label={t("browser.loopLibrary")}
        aria-busy={semanticSearchBusy || refreshIndexBusy}
        tabIndex={0}
      >
        {trimmedQuery && semanticSearchNotice && <small className="loop-library-search-notice" role="status">{semanticSearchNotice}</small>}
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
                  <small>{(hasSelectedSemanticResults ? semanticResults?.find((result) => result.id === loop.id)?.analysis?.description : undefined) || loop.tags.join(" · ") || t("browser.audioLoop")}</small>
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
