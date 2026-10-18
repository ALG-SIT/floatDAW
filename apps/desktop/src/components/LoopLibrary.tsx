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
  semanticMode?: boolean;
  onSemanticModeChange?(enabled: boolean): void;
  onSemanticSearch?(query: string): void;
  semanticSearchBusy?: boolean;
  semanticSearchPending?: boolean;
  semanticSearchNotice?: string;
  onPollIndex?(): Promise<LoopLibraryIndexStatus>;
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
}

export interface SemanticLoopResult extends LoopEntry {
  score: number;
  semantic: boolean;
  analysis: { description?: string } | null;
}

const PAGE_SIZE = 50;

export function LoopLibrary({
  entries,
  query,
  playingPreview,
  onPreview,
  onImport,
  onChooseFolder,
  semanticResults,
  semanticMode: controlledSemanticMode,
  onSemanticModeChange,
  onSemanticSearch,
  semanticSearchBusy = false,
  semanticSearchPending = false,
  semanticSearchNotice,
  onPollIndex,
  onRefreshIndex,
  refreshIndexBusy = false,
  loopFolders = [],
  onRemoveFolder,
}: LoopLibraryProps) {
  const { t } = useI18n();
  const [page, setPage] = useState(1);
  const [prevQuery, setPrevQuery] = useState(query);
  const [internalSemanticMode, setInternalSemanticMode] = useState(false);
  const semanticMode = controlledSemanticMode ?? internalSemanticMode;
  const setSemanticMode = (enabled: boolean) => {
    if (controlledSemanticMode === undefined) setInternalSemanticMode(enabled);
    onSemanticModeChange?.(enabled);
  };

  useEffect(() => {
    if (!semanticMode || !onSemanticSearch || !query.trim()) return;
    let cancelled = false;
    let retryTimer: number | null = null;
    const run = async () => {
      if (cancelled) return;
      if (onPollIndex) {
        try {
          const status = await onPollIndex();
          if (cancelled) return;
          if (status.indexing || status.retry_pending) return;
        } catch {
          if (!cancelled) retryTimer = window.setTimeout(() => void run(), 1500);
          return;
        }
      }
      if (!cancelled) onSemanticSearch(query.trim());
    };
    const timeout = window.setTimeout(() => {
      void run();
    }, 300);
    return () => {
      cancelled = true;
      window.clearTimeout(timeout);
      if (retryTimer !== null) window.clearTimeout(retryTimer);
    };
  }, [onPollIndex, onSemanticSearch, query, semanticMode]);

  useEffect(() => {
    if (!semanticMode || !semanticSearchPending || semanticSearchBusy || !onSemanticSearch || !query.trim()) return;
    let cancelled = false;
    let timeout: number | null = null;
    const poll = async () => {
      if (!onPollIndex) {
        onSemanticSearch(query.trim());
        return;
      }
      try {
        const status = await onPollIndex();
        if (cancelled) return;
        if (status.indexing || status.retry_pending) {
          timeout = window.setTimeout(() => void poll(), 1500);
        } else {
          onSemanticSearch(query.trim());
          timeout = window.setTimeout(() => void poll(), 1500);
        }
      } catch {
        if (!cancelled) timeout = window.setTimeout(() => void poll(), 1500);
      }
    };
    timeout = window.setTimeout(() => void poll(), 1500);
    return () => {
      cancelled = true;
      if (timeout !== null) window.clearTimeout(timeout);
    };
  }, [onPollIndex, onSemanticSearch, query, semanticMode, semanticSearchPending, semanticSearchBusy]);

  if (query !== prevQuery) {
    setPrevQuery(query);
    setPage(1);
  }

  const normalizedQuery = query.trim().toLowerCase();

  const filteredEntries = useMemo(() => {
    if (semanticMode && semanticResults) return semanticResults;
    if (!normalizedQuery) return entries;
    return entries.filter((loop) => {
      const matchName = loop.name.toLowerCase().includes(normalizedQuery);
      const matchPath = loop.path.toLowerCase().includes(normalizedQuery);
      const matchTags = loop.tags.some((tag) =>
        tag.toLowerCase().includes(normalizedQuery)
      );
      return matchName || matchPath || matchTags;
    });
  }, [entries, normalizedQuery, semanticMode, semanticResults]);
  const hasSelectedSemanticResults = semanticMode && semanticResults !== undefined;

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
      {(onSemanticSearch || onRefreshIndex) && <div className="loop-library-search-mode">
        {onSemanticSearch && <button type="button" aria-pressed={semanticMode} onClick={() => setSemanticMode(!semanticMode)}>
          {semanticMode ? t("browser.semanticSearchOn") : t("browser.semanticSearch")}
        </button>}
        {onRefreshIndex && <button type="button" disabled={refreshIndexBusy} onClick={onRefreshIndex}>{t("browser.refreshLoops")}</button>}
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
        {semanticMode && (semanticSearchBusy || semanticSearchPending) && <small role="status">{t("browser.searchingLoops")}</small>}
        {semanticMode && semanticSearchNotice && <small role="status">{semanticSearchNotice}</small>}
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
                <small>{(semanticMode ? semanticResults?.find((result) => result.id === loop.id)?.analysis?.description : undefined) || loop.tags.join(" · ") || t("browser.audioLoop")}</small>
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
