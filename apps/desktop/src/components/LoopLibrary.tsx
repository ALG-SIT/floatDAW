import { useMemo, useState } from "react";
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
}

const PAGE_SIZE = 50;

export function LoopLibrary({
  entries,
  query,
  playingPreview,
  onPreview,
  onImport,
  onChooseFolder,
}: LoopLibraryProps) {
  const { t } = useI18n();
  const [page, setPage] = useState(1);
  const [prevQuery, setPrevQuery] = useState(query);

  if (query !== prevQuery) {
    setPrevQuery(query);
    setPage(1);
  }

  const normalizedQuery = query.trim().toLowerCase();

  const filteredEntries = useMemo(() => {
    if (!normalizedQuery) return entries;
    return entries.filter((loop) => {
      const matchName = loop.name.toLowerCase().includes(normalizedQuery);
      const matchPath = loop.path.toLowerCase().includes(normalizedQuery);
      const matchTags = loop.tags.some((tag) =>
        tag.toLowerCase().includes(normalizedQuery)
      );
      return matchName || matchPath || matchTags;
    });
  }, [entries, normalizedQuery]);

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
      {entries.length === 0 ? (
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
                <small>{loop.tags.join(" · ") || t("browser.audioLoop")}</small>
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
