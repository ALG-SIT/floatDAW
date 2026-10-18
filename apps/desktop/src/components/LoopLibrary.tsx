import { useMemo, useState } from "react";
import { useEffect } from "react";
import { Icon } from "./Icon";
import { useI18n } from "../i18n";
import type { LoopEntry } from "../types";

export interface LoopLibraryProps {
  entries: LoopEntry[];
  query: string;
  playingPreview: string | null;
  onPreview(path: string): void;
  onImport(path: string): void;
  onChooseFolder(): void;
  semanticResults?: SemanticLoopResult[];
  onSemanticSearch?(query: string): void;
  semanticSearchBusy?: boolean;
  semanticSearchPending?: boolean;
  semanticSearchNotice?: string;
  onPollIndex?(): Promise<LoopLibraryIndexStatus>;
  indexStatus?: LoopLibraryIndexStatus | null;
  onRefreshIndex?(): void;
  refreshIndexBusy?: boolean;
  loopFolders?: string[];
  onRemoveFolder?(folder: string): void;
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
  onChooseFolder,
  semanticResults,
  onSemanticSearch,
  semanticSearchBusy = false,
  semanticSearchPending = false,
  semanticSearchNotice,
  onPollIndex,
  indexStatus,
  onRefreshIndex,
  refreshIndexBusy = false,
  loopFolders = [],
  onRemoveFolder,
}: LoopLibraryProps) {
  const { t } = useI18n();
  const [page, setPage] = useState(1);
  const [prevQuery, setPrevQuery] = useState(query);
  const trimmedQuery = query.trim();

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

  if (query !== prevQuery) {
    setPrevQuery(query);
    setPage(1);
  }

  const normalizedQuery = query.trim().toLowerCase();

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
  // Only while a refresh runs: after a worker outage unprocessed loops wait for
  // the retry, which the search notice already explains.
  const showProgress = progress !== undefined && progress.total > 0 && indexStatus?.indexing === true;

  const totalPages = Math.max(1, Math.ceil(filteredEntries.length / PAGE_SIZE));
  const currentPage = Math.min(Math.max(1, page), totalPages);

  if (page !== currentPage) {
    setPage(currentPage);
  }

  const pagedEntries = useMemo(() => {
    const start = (currentPage - 1) * PAGE_SIZE;
    return filteredEntries.slice(start, start + PAGE_SIZE);
  }, [filteredEntries, currentPage]);

  return (
    <div className="loop-library">
      {showProgress && progress && <div className="loop-library-progress" role="status">
        <span>{t("browser.vectorizationProgress", { processed: progress.processed, total: progress.total, percent: progressPercent })}</span>
        <progress max={progress.total} value={progress.processed} aria-label={t("browser.vectorizationLabel")} />
        {progress.failed > 0 && <small>{t("browser.vectorizationFailed", { count: progress.failed })}</small>}
      </div>}
      {(onSemanticSearch || onRefreshIndex) && <div className="loop-library-search-mode">
        {onRefreshIndex && <button type="button" disabled={refreshIndexBusy} onClick={onRefreshIndex} aria-label={t("browser.refreshLoops")} title={t("browser.refreshLoops")}><Icon name="refresh" /></button>}
        {onChooseFolder && onRemoveFolder && <details className="loop-library-folders">
          <summary>{t("browser.loopFolders")}</summary>
          <div className="loop-library-folder-controls">
            <button type="button" disabled={refreshIndexBusy} onClick={onChooseFolder}>{t("browser.addFolder")}</button>
            {loopFolders.length === 0 ? <small>{t("browser.noLoopFolders")}</small> : loopFolders.map((folder) => (
              <div className="loop-library-folder-row" key={folder}>
                <span title={folder}>{folder.split(/[\\/]/).filter(Boolean).at(-1) || folder}</span>
                <button type="button" disabled={refreshIndexBusy} aria-label={t("browser.removeFolderNamed", { folder })} onClick={() => onRemoveFolder(folder)}>
                  {t("browser.removeFolder")}
                </button>
              </div>
            ))}
          </div>
        </details>}
        {trimmedQuery && semanticSearchBusy && <small role="status">{t("browser.searchingLoops")}</small>}
        {trimmedQuery && semanticSearchNotice && <small role="status">{semanticSearchNotice}</small>}
      </div>}
      {entries.length === 0 && !hasSelectedSemanticResults ? (
        <button
          type="button"
          className="loop-library-empty"
          onClick={onChooseFolder}
        >
          {t("browser.chooseLoopFolder")}
        </button>
      ) : filteredEntries.length === 0 ? (
        <p className="loop-library-empty loop-library-no-match">
          {t("browser.noMatches")}
        </p>
      ) : (
        <>
          {totalPages > 1 && (
            <nav
              aria-label={t("browser.loopLibrary")}
              className="loop-library-pages"
            >
              <button
                type="button"
                disabled={currentPage <= 1}
                onClick={() => setPage((p) => Math.max(1, p - 1))}
              >
                {t("pluginEditor.previousPage")}
              </button>
              <span>
                {currentPage} / {totalPages} · {filteredEntries.length}
              </span>
              <button
                type="button"
                disabled={currentPage >= totalPages}
                onClick={() => setPage((p) => Math.min(totalPages, p + 1))}
              >
                {t("pluginEditor.nextPage")}
              </button>
            </nav>
          )}
          {pagedEntries.map((loop) => (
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
        </>
      )}
    </div>
  );
}

export default LoopLibrary;
