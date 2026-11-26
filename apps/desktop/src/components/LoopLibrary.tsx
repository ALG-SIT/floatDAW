import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import { Icon } from "./Icon";
import { invoke } from "@tauri-apps/api/core";
import { createPortal } from "react-dom";
import { LoopTempoSetting, LoopTempoBadge, useLoopTempoMatch } from "./LoopTempoMatch";
import { emitLoopDrag } from "../loopDrag";
import { type AcousticCandidates, BPM_FILTER_MIN, BPM_FILTER_MAX, loopFacts, type MusicalMetadata } from "../sampleMetadata";
import { LoopWaveform, useLoopWaveform } from "./LoopWaveform";
import { EMPTY_LOOP_FILTERS, LoopFilterPanel, buildSampleFilters, type LoopFilterDraft } from "./LoopFilterPanel";
import { useI18n } from "../i18n";
import type { KeySignature, LoopEntry } from "../types";
import "./loop-library-ux.css";

export interface LoopLibraryProps {
  entries: LoopEntry[];
  query: string;
  playingPreview: string | null;
  onPreview(path: string): void;
  projectBpm?: number;
  projectKey?: KeySignature | null;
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
  vectorization?: {
    total: number; processed: number; embedded: number; failed: number;
    /** Current refresh step; older backends omit it. */
    phase?: "analyzing" | "embedding" | "tagging";
    phase_total?: number;
    phase_done?: number;
  };
}

export interface SemanticLoopResult extends LoopEntry {
  score: number;
  semantic: boolean;
  analysis: { description?: string; musical?: MusicalMetadata; acoustic_candidates?: AcousticCandidates } | null;
}

const PAGE_SIZE = 50;
/** Filtered searches rank the whole index, so keep enough results to scroll through. */
const FILTER_RESULT_LIMIT = 300;
/** Re-run the current query this often while new loops are being vectorized. */
const INDEXING_SEARCH_INTERVAL_MS = 10_000;
const INDEXING_STATUS_INTERVAL_MS = 2_000;
const IDLE_STATUS_INTERVAL_MS = 30_000;

export function LoopLibrary({
  entries,
  query,
  playingPreview,
  onPreview,
  projectBpm,
  projectKey,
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
  const [filterDraft, setFilterDraft] = useState<LoopFilterDraft>(EMPTY_LOOP_FILTERS);
  const { filters, bpmError } = useMemo(() => buildSampleFilters(filterDraft), [filterDraft]);
  const [browseMetadata, setBrowseMetadata] = useState<SemanticLoopResult[]>([]);
  const browsing = projectBpm !== undefined && entries.length > 0 && !query.trim();
  useEffect(() => {
    if (!browsing) return;
    let cancelled = false;
    invoke<{ results: SemanticLoopResult[] }>("search_loop_library", { query: "", limit: 100 })
      .then(response => { if (!cancelled) setBrowseMetadata(response?.results ?? []); })
      .catch(() => { if (!cancelled) setBrowseMetadata([]); });
    return () => { cancelled = true; };
  }, [browsing, entries, indexStatus?.indexing]);
  const hasFilters = Object.keys(filters).length > 0;
  const filterRequestKey = JSON.stringify([query.trim(), filters]);
  const [filterResponse, setFilterResponse] = useState<{ key: string; results: SemanticLoopResult[] } | null>(null);
  const [filterError, setFilterError] = useState<string | null>(null);
  const [filterBusy, setFilterBusy] = useState(false);
  const filterPending = hasFilters && filterResponse?.key !== filterRequestKey;
  // While a new filtered search runs, keep showing the previous results (dimmed) instead of "no match".
  const filteredResults = filterResponse?.results ?? [];
  // Own the structured IPC request here so old App callback clients remain unchanged.
  // Cancellation fences late results when query/filter changes or the component unmounts.
  useEffect(() => {
    if (!hasFilters) { setFilterBusy(false); setFilterError(null); setFilterResponse(null); return; }
    let cancelled = false;
    let timeout: number;
    const search = async () => {
      setFilterBusy(true);
      setFilterError(null);
      try {
        const response = await invoke<{ results: SemanticLoopResult[] }>("search_loop_library", { query: query.trim(), limit: FILTER_RESULT_LIMIT, filters });
        if (!cancelled) setFilterResponse({ key: filterRequestKey, results: response.results });
      } catch {
        if (!cancelled) { setFilterResponse({ key: filterRequestKey, results: [] }); setFilterError(t("loopFilter.searchFailed")); }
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
  const [folder, setFolder] = useState("");
  const folders = useMemo(() => [...new Set(entries.map(entry => entry.folder).filter(Boolean))], [entries]);
  const activeFolder = folders.includes(folder) ? folder : "";
  useEffect(() => { if (folder !== activeFolder) setFolder(activeFolder); }, [folder, activeFolder]);
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const paginationKey = JSON.stringify([hasFilters ? filterRequestKey : normalizedQuery, activeFolder]);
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
    const results = hasFilters ? filteredResults : normalizedQuery && semanticResults ? semanticResults
      : !normalizedQuery ? entries : entries.filter(loop => [loop.name, loop.path, ...loop.tags]
        .some(value => value.toLowerCase().includes(normalizedQuery)));
    return activeFolder ? results.filter(loop => loop.folder === activeFolder) : results;
  }, [entries, normalizedQuery, semanticResults, hasFilters, filteredResults, activeFolder]);
  const hasSelectedSemanticResults = hasFilters || (normalizedQuery !== "" && semanticResults !== undefined);
  const selectedResults = hasFilters ? filteredResults : semanticResults;
  const resultById = new Map((selectedResults ?? browseMetadata).map(result => [result.id, result]));
  const progress = indexStatus?.vectorization;
  const phaseTotal = progress?.phase_total ?? progress?.total ?? 0;
  const phaseDone = Math.min(phaseTotal, progress?.phase_done ?? progress?.processed ?? 0);
  const progressPercent = phaseTotal > 0 ? Math.min(100, Math.floor((phaseDone / phaseTotal) * 100)) : 0;
  const showIndexProgress = progress !== undefined && phaseTotal > 0 && indexStatus?.indexing === true;
  const indexProgressText = !progress ? "" : progress.phase === "analyzing"
    ? t("browser.loopIndexAnalyzing", { done: phaseDone, total: phaseTotal, percent: progressPercent })
    : progress.phase === "tagging"
      ? t("browser.loopIndexTagging", { done: phaseDone, total: phaseTotal, percent: progressPercent })
      : t("browser.vectorizationProgress", { processed: phaseDone, total: phaseTotal, percent: progressPercent });
  const searching = semanticSearchBusy || filterBusy || filterPending;
  const waitingForFirstResults = searching && (hasFilters ? filterResponse === null : filteredEntriesEmptyBeforeSearch(trimmedQuery, semanticResults));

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
  }, [filteredEntries.length, refreshIndexBusy, renderGeneration, visibleCount]);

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

  const drag = useLoopDragSource();
  const tempoMatch = useLoopTempoMatch();

  return (
    <div className="loop-library-shell">
      {showIndexProgress && <div className="loop-library-progress" role="status" aria-live="polite">
        <span>{indexProgressText}</span>
        <progress max={phaseTotal} value={phaseDone} aria-label={t("browser.vectorizationLabel")} />
      </div>}
      <LoopFilterPanel draft={filterDraft} onChange={setFilterDraft} bpmError={bpmError}>
        <LoopQuickFilters draft={filterDraft} onChange={setFilterDraft} bpm={projectBpm} projectKey={projectKey} />
      </LoopFilterPanel>
      {filterError && <small className="loop-library-filter-error" role="alert">{filterError}</small>}
      <div
        ref={scrollContainerRef}
        className="loop-library"
        role="region"
        aria-label={t("browser.loopLibrary")}
        aria-busy={searching || refreshIndexBusy}
        tabIndex={0}
      >
        {(hasSelectedSemanticResults || trimmedQuery || entries.length > 0) && <div className="loop-library-summary" role="status" aria-live="polite">
          {folders.length > 1 && <div className="loop-folder-tabs" role="group" aria-label={t("loopE.folders")}>
            {["", ...folders].map(path => <button key={path} type="button" aria-pressed={path === activeFolder}
              title={path || undefined} onClick={() => setFolder(path)}>{path ? path.split(/[\\/]/).filter(Boolean).at(-1) ?? path : t("loopE.allFolders")}</button>)}
          </div>}
          {searching
            ? <span className="loop-library-searching"><span className="loop-library-spinner" aria-hidden="true" />{t("browser.searchingLoops")}</span>
            : <span>{t("browser.loopResultCount", { count: filteredEntries.length })}</span>}
          {!hasFilters && trimmedQuery && semanticSearchNotice && <small className="loop-library-search-notice">{semanticSearchNotice}</small>}
        </div>}
        {entries.length === 0 && !hasSelectedSemanticResults ? (
          <p className="loop-library-empty">
            {t("browser.manageFoldersInSettings")}
          </p>
        ) : filteredEntries.length === 0 ? (
          waitingForFirstResults ? null : <p className="loop-library-empty loop-library-no-match">
            {t("browser.noMatches")}
          </p>
        ) : (
          <div className={`loop-library-results${searching ? " is-stale" : ""}`}>
            {filteredEntries.slice(0, shownCount).map((loop) => {
              const result = resultById.get(loop.id);
               const bpm = result?.analysis?.musical?.tempo_candidates[0]?.bpm;
              const playing = playingPreview === loop.path;
              return (
                <article
                  key={loop.id}
                  className={`loop-entry${playing ? " is-playing" : ""}${drag.draggingPath === loop.path ? " is-dragging" : ""}`}
                  {...drag.handlers(loop, tempoMatch.enabled ? bpm : undefined)}
                  onPointerEnter={() => tempoMatch.setBpm(bpm)}
                  onFocus={() => tempoMatch.setBpm(bpm)}
                >
                  <LoopResultContent loop={loop} analysis={result?.analysis} playing={playing} onPreview={onPreview}
                    badge={<LoopTempoBadge from={bpm} to={tempoMatch.enabled ? projectBpm : undefined} />} />
                </article>
              );
            })}
            <p className="loop-library-load-status" role="status" aria-live="polite">
              {hasMore
                ? t("browser.loopShowingCount", { shown: shownCount, total: filteredEntries.length })
                : indexStatus && indexStatus.total > 0 && indexStatus.embedded === indexStatus.total
                  ? t("loopE.allAnalyzed", { count: indexStatus.total })
                  : t("browser.loopAllLoaded", { count: filteredEntries.length })}
            </p>
          </div>
        )}
      </div>
      {projectBpm !== undefined && entries.length > 0 && <LoopTempoSetting {...tempoMatch} targetBpm={projectBpm} />}
      {drag.ghost && createPortal(
        <div className="loop-drag-ghost" style={{ left: drag.ghost.x + 14, top: drag.ghost.y + 10 }} aria-hidden="true">
          <Icon name="plus" />{drag.ghost.name}
        </div>,
        document.body,
      )}
    </div>
  );
}

function LoopQuickFilters({ draft, onChange, bpm, projectKey }: {
  draft: LoopFilterDraft; onChange(draft: LoopFilterDraft): void; bpm?: number; projectKey?: KeySignature | null;
}) {
  const { t } = useI18n();
  const update = (patch: Partial<LoopFilterDraft>) => onChange({ ...draft, ...patch });
  const nearBpm = bpm !== undefined && bpm >= BPM_FILTER_MIN && bpm <= BPM_FILTER_MAX;
  const min = nearBpm ? String(Math.max(BPM_FILTER_MIN, Math.floor(bpm * .9))) : "";
  const max = nearBpm ? String(Math.min(BPM_FILTER_MAX, Math.ceil(bpm * 1.1))) : "";
  const tempoActive = draft.bpmMin === min && draft.bpmMax === max;
  const keyMode = projectKey?.mode === "major" ? "major"
    : projectKey?.mode.endsWith("_minor") ? "minor" : "";
  const keyTonic = projectKey ? String(projectKey.tonic) : "";
  const keyActive = draft.keyTonic === keyTonic && draft.keyMode === keyMode;
  return <>
    {(["loop", "oneshot"] as const).map(kind => <button key={kind} type="button" aria-pressed={draft.kind === kind}
      onClick={() => update({ kind: draft.kind === kind ? "" : kind })}>{t(kind === "loop" ? "loopFilter.kindLoop" : "loopFilter.kindOneshot")}</button>)}
    {nearBpm && <button type="button" aria-pressed={tempoActive} onClick={() => update({ bpmMin: tempoActive ? "" : min, bpmMax: tempoActive ? "" : max })}
      title={t("loopE.nearBpm")}>{t("loopFilter.chipTempoRange", { min, max })}</button>}
    {keyTonic && <button type="button" aria-pressed={keyActive} onClick={() => update({ keyTonic: keyActive ? "" : keyTonic, keyMode: keyActive ? "" : keyMode })}>{t("loopE.songKey")}</button>}
  </>;
}

function LoopResultContent({ loop, analysis, playing, onPreview, badge }: {
  loop: LoopEntry; analysis: SemanticLoopResult["analysis"] | undefined; playing: boolean; onPreview(path: string): void;
  /** Tempo-match badge shown beside the name. */
  badge?: ReactNode;
}) {
  const { t, language } = useI18n();
  const [element, setElement] = useState<HTMLElement | null>(null);
  const data = useLoopWaveform(loop.path, element);
  const duration = data?.duration_seconds ?? 0;
  const musical = analysis?.musical;
  const kind = musical?.sample_kind.value;
  const facts = loopFacts(t, musical, analysis?.acoustic_candidates);
  const sound = facts.find(fact => fact.kind === "sound");
  const activate = () => onPreview(loop.path);
  // Source meter is not indexed. Only show an approximate 4/4 bar count when
  // a loop's measured length and candidate tempo actually fit whole bars.
  const bars = duration * (musical?.tempo_candidates[0]?.bpm ?? 0) / 240;
  const length = duration <= 0 ? "—" : kind === "loop" && Math.round(bars) >= 1 && Math.abs(bars - Math.round(bars)) < 0.04
    ? `≈${t("loopE.bars", { count: Math.round(bars) })}`
    : t("loopE.seconds", { seconds: new Intl.NumberFormat(language, { maximumFractionDigits: 2 }).format(duration) });
  const tone = kind === "oneshot" || (!musical?.key_candidates.length && kind === "loop") ? "rhythmic"
    : musical?.key_candidates.length ? "tonal" : "neutral";
  return <>
    <button type="button" className="loop-entry-play" aria-label={t("browser.previewLoop", { name: loop.name })} aria-pressed={playing} onClick={activate}>
      <Icon name={playing ? "stop" : "play"} size={14} />
    </button>
    <div ref={setElement} className="loop-entry-body">
      <div className="loop-tempo-entry-title">
        <strong className="loop-entry-name" title={[loop.path, analysis?.description].filter(Boolean).join("\n")}>{loop.name}</strong>
        {badge}
      </div>
      <div className="loop-entry-facts" title={[...facts.filter(fact => fact.kind !== "sound").map(fact => fact.text.replace(/[?？]$/, "")), length].join(" · ")}>
        {(["bpm", "key", "type"] as const).map(kind => {
          const fact = facts.find(item => item.kind === kind);
          const text = fact?.text.replace(/[?？]$/, "") ?? "—";
          return <span key={kind} className={`loop-entry-fact is-${kind}${fact?.stated ? " is-stated" : ""}`} title={fact?.title}>{text}</span>;
        })}
        <span className="loop-entry-fact is-length" title={length}>{length}</span>
      </div>
    </div>
    <LoopWaveform data={data} playing={playing} tone={tone} label={t("browser.loopWaveform", { name: loop.name })} onActivate={activate} />
    {playing && sound && <div className="loop-entry-fact is-sound" title={sound.title}>
      {sound.text.split(" · ").map(tag => <span key={tag} className="loop-sound-tag">{tag}</span>)}
    </div>}
    {analysis?.description && <small className="loop-entry-description">{analysis.description}</small>}
  </>;
}

const DRAG_THRESHOLD_PX = 5;

/**
 * Drags a loop row onto the timeline with pointer events (see loopDrag.ts). A press that
 * moves less than the threshold stays an ordinary click, so audition keeps working.
 */
function useLoopDragSource() {
  const stateRef = useRef<{ path: string; name: string; bpm?: number; pointerId: number; x: number; y: number; active: boolean; element: HTMLElement } | null>(null);
  const suppressClickRef = useRef(false);
  const [ghost, setGhost] = useState<{ path: string; name: string; x: number; y: number } | null>(null);

  const finish = useCallback((event: "drop" | "leave", x = 0, y = 0) => {
    const state = stateRef.current;
    stateRef.current = null;
    if (!state?.active) return;
    if (state.element.hasPointerCapture?.(state.pointerId)) state.element.releasePointerCapture(state.pointerId);
    setGhost(null);
    // The click that follows the release must not start a preview.
    suppressClickRef.current = true;
    window.setTimeout(() => { suppressClickRef.current = false; }, 0);
    emitLoopDrag(event === "drop" ? { type: "drop", paths: [state.path], x, y } : { type: "leave" });
  }, []);

  useEffect(() => {
    if (!ghost) return;
    const onKeyDown = (event: KeyboardEvent) => { if (event.key === "Escape") { event.preventDefault(); event.stopImmediatePropagation(); finish("leave"); } };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [ghost !== null, finish]);

  // Unmounting mid-drag must not leave the timeline highlighted.
  useEffect(() => () => { if (stateRef.current?.active) emitLoopDrag({ type: "leave" }); }, []);

  const handlers = (loop: LoopEntry, bpm?: number) => ({
    onPointerDown(event: ReactPointerEvent<HTMLElement>) {
      if (event.button !== 0 || !event.isPrimary) return;
      if ((event.target as HTMLElement).closest(".loop-entry-play")) return;
      stateRef.current = { path: loop.path, name: loop.name, bpm, pointerId: event.pointerId, x: event.clientX, y: event.clientY, active: false, element: event.currentTarget };
    },
    onPointerMove(event: ReactPointerEvent<HTMLElement>) {
      const state = stateRef.current;
      if (!state || state.pointerId !== event.pointerId) return;
      if (!state.active) {
        if (Math.hypot(event.clientX - state.x, event.clientY - state.y) < DRAG_THRESHOLD_PX) return;
        state.active = true;
        state.element.setPointerCapture?.(event.pointerId);
        emitLoopDrag({ type: "enter", paths: [state.path], name: state.name, bpm: state.bpm, x: event.clientX, y: event.clientY });
      } else {
        emitLoopDrag({ type: "over", x: event.clientX, y: event.clientY });
      }
      event.preventDefault();
      setGhost({ path: state.path, name: state.name, x: event.clientX, y: event.clientY });
    },
    onPointerUp(event: ReactPointerEvent<HTMLElement>) {
      if (stateRef.current?.pointerId !== event.pointerId) return;
      if (stateRef.current.active) finish("drop", event.clientX, event.clientY);
      else stateRef.current = null;
    },
    onPointerLeave(event: ReactPointerEvent<HTMLElement>) {
      if (!stateRef.current?.active && stateRef.current?.pointerId === event.pointerId) stateRef.current = null;
    },
    onPointerCancel(event: ReactPointerEvent<HTMLElement>) {
      if (stateRef.current?.pointerId === event.pointerId) finish("leave");
    },
    // Capture is also lost when the row re-renders away mid-drag; treat that as a cancel.
    onLostPointerCapture(event: ReactPointerEvent<HTMLElement>) {
      if (stateRef.current?.active && stateRef.current.pointerId === event.pointerId) finish("leave");
    },
    onClickCapture(event: ReactMouseEvent<HTMLElement>) {
      if (!suppressClickRef.current) return;
      suppressClickRef.current = false;
      event.preventDefault();
      event.stopPropagation();
    },
  });

  return { ghost, draggingPath: ghost?.path ?? null, handlers };
}

/** True when a text query has no ranked results yet, so an empty list means "still searching". */
function filteredEntriesEmptyBeforeSearch(query: string, semanticResults: SemanticLoopResult[] | undefined) {
  return query !== "" && semanticResults === undefined;
}

export default LoopLibrary;
