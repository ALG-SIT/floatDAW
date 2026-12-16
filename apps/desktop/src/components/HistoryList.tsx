import { useId, useMemo, useState } from "react";
import { useI18n } from "../i18n";
import { groupHistory } from "../historyGroups";
import { historyDisplayLabel, priorHistoryDisplayLabel, type EffectName } from "../historyDisplayLabel";
import { formatPan } from "../panUnits";
import type { DesktopState, DiffChange, HistoryEntry } from "../types";
import { Icon, type IconName } from "./Icon";
import { shortcutHint } from "./ShortcutsDialog";
import "../history-list.css";
import "../history-redo.css";

type Filter = "all" | "user" | "ai";
export type HistoryMovePlan = readonly HistoryEntry[][];
const EMPTY_HISTORY: HistoryEntry[] = [];

function trackParam(value: unknown) {
  if (!value || typeof value !== "object" || !("type" in value) || value.type !== "track_param"
    || !("value" in value)) return null;
  const param = value.value;
  if (!param || typeof param !== "object" || !("type" in param) || !("value" in param)) return null;
  return param;
}

function repeatKey(entry: HistoryEntry): string | null {
  if (entry.undo_group || entry.diff.changes.length !== 1) return null;
  const change = entry.diff.changes[0];
  const before = trackParam(change.before);
  const after = trackParam(change.after);
  if (change.operation !== "set" || !change.target.id || !before || !after || before.type !== after.type) return null;
  if (after.type !== "volume" && after.type !== "pan" && after.type !== "mute" && after.type !== "solo") return null;
  return JSON.stringify([entry.actor, entry.source, change.target.type, change.target.id, after.type]);
}

function projectRows(history: HistoryEntry[]) {
  const steps = groupHistory(history).map(row => row.kind === "group" ? row.entries : [row.entry]);
  const rows: { entries: HistoryEntry[]; start: number; end: number; repeat: string | null }[] = [];
  steps.forEach((entries, start) => {
    const repeat = repeatKey(entries[0]);
    const last = rows.at(-1);
    if (repeat && last?.repeat === repeat) {
      last.entries.push(...entries);
      last.end = start + 1;
    } else rows.push({ entries: [...entries], start, end: start + 1, repeat });
  });
  return { steps, rows };
}

const clock = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
/** Formats a history or save timestamp as a 24-hour clock, or null for a missing/invalid time. */
export function historyClock(timestamp: number) {
  return Number.isFinite(timestamp) && timestamp >= 1e11 && timestamp <= 8.64e15 ? clock.format(timestamp) : null;
}

function changeIcon(change?: DiffChange): IconName {
  if (change?.target.type === "effect") return "power";
  if (change?.target.type === "clip") return "audio";
  if (change?.operation === "add") return "plus";
  if (change?.operation === "delete") return "delete";
  if (change?.target.type === "tempo_change") return "tempo";
  if (trackParam(change?.after)) return "mix";
  return "draw";
}

export function HistoryList({ project, busy, onUndo, onRedo, effectName = plugin => plugin.id }: {
  project: Pick<DesktopState, "history" | "redo_history" | "prior_history" | "prior_history_truncated" | "can_undo" | "can_redo" | "tracks">;
  busy: boolean;
  onUndo: (plan: HistoryMovePlan) => void;
  onRedo: (plan: HistoryMovePlan) => void;
  effectName?: EffectName;
}) {
  const { t } = useI18n();
  const [filter, setFilter] = useState<Filter>("all");
  const [priorOpen, setPriorOpen] = useState(false);
  const priorId = useId();
  const { steps, rows } = useMemo(() => projectRows(project.history), [project.history]);
  const redoHistory = project.redo_history ?? EMPTY_HISTORY;
  const redoSteps = useMemo(() => groupHistory(redoHistory).map(row =>
    row.kind === "group" ? row.entries : [row.entry]), [redoHistory]);
  const matches = (actor: "user" | "ai") => filter === "all" || filter === actor;
  const prior = project.prior_history ?? [];
  const visiblePrior = prior.filter(entry => matches(entry.actor));
  const visibleRows = rows.filter(row => row.entries.some(entry => matches(entry.actor.type)));
  const redoRows = redoSteps.map((entries, index) => ({ entries, index }))
    .filter(row => row.entries.some(entry => matches(entry.actor.type))).reverse();
  const describe = (entry: HistoryEntry, oldest: HistoryEntry, applied = true) => {
    const first = entry.diff.changes[0];
    if (entry.diff.changes.length !== 1 || !first) return t("history.changesCount", { count: entry.diff_summary.change_count });
    const before = trackParam(oldest.diff.changes[0]?.before);
    const after = trackParam(first.after);
    if (before && after && before.type === after.type) {
      const a = before.value;
      const b = after.value;
      if (typeof a === "number" && typeof b === "number") {
        if (after.type === "volume") return `${a.toFixed(1)} → ${b.toFixed(1)} dB`;
        if (after.type === "pan") return `${t("track.panLabel")} ${formatPan(a)} → ${formatPan(b)}`;
      }
      if (typeof a === "boolean" && typeof b === "boolean" && (after.type === "mute" || after.type === "solo")) {
        const state = (value: boolean) => t(value ? "send.stateOn" : "send.stateOff");
        return `${t(after.type === "mute" ? "contextInspector.track.muteLabel" : "contextInspector.track.soloLabel")} ${state(a)} → ${state(b)}`;
      }
    }
    if (applied && first.target.type === "effect" && first.operation === "add") {
      for (const track of project.tracks) {
        const index = track.effects.findIndex(effect => effect.id === first.target.id);
        if (index >= 0) return t("inspC.insertPosition", { position: index + 1 });
      }
    }
    if (["string", "number"].includes(typeof first.before) && ["string", "number"].includes(typeof first.after)) {
      return `${String(first.before)} → ${String(first.after)}`;
    }
    return t("history.changesCount", { count: entry.diff_summary.change_count });
  };

  const renderRow = (entry: HistoryEntry, oldest = entry, count = 1, undoUntil?: number) => {
    const time = historyClock(entry.timestamp);
    const actor = entry.actor.type === "user" ? t("history.actorYou") : entry.source === "mcp" ? t("history.actorExternal") : t("history.actorAi");
    const label = historyDisplayLabel(entry, project.tracks, effectName, t);
    return <div className="hist-row" key={entry.history_entry_id}>
      <span className="hist-icon"><Icon name={changeIcon(entry.diff.changes[0])} size={13} /></span>
      <div className="hist-text">
        <strong title={`${label} · ${actor}`}>{label}</strong>
        <small title={describe(entry, oldest)}>{describe(entry, oldest)}{count > 1 && ` · ${t("inspC.repeats", { count })}`}</small>
      </div>
      {time && <time className="hist-time" dateTime={new Date(entry.timestamp).toISOString()}>{time}</time>}
      {!!undoUntil && <button className="hist-return" type="button" disabled={busy || !project.can_undo}
        aria-label={`${t("inspC.undoTo")} · ${label}`} onClick={() => onUndo(steps.slice(0, undoUntil))}>{t("inspC.undoTo")}</button>}
    </div>;
  };

  return <section id="context-panel-history" role="tabpanel" aria-labelledby="context-tab-history" className="history-section hist-panel">
    <header className="hist-heading">
      <h2>{t("history.title")}</h2>
      <div className="hist-filter" role="group" aria-label={t("history.subtitle")}>
        {([ ["all", "inspC.all"], ["user", "history.actorYou"], ["ai", "history.actorAi"] ] as const).map(([id, label]) => (
          <button key={id} type="button" aria-pressed={filter === id} onClick={() => setFilter(id)}>{t(label)}</button>
        ))}
      </div>
    </header>
    {redoRows.length > 0 && <div data-testid="history-redo-list">
      <div className="hist-redo-heading">
        <span>{t("redoV5.undone", { count: redoRows.reduce((count, { entries }) => count + entries.length, 0) })}</span>
        <span>{t("redoV5.shortcut", { shortcut: shortcutHint("redo") ?? "" })}</span>
      </div>
      {redoRows.map(({ entries, index }) => {
        const entry = entries[entries.length - 1];
        const label = entry.undo_group?.label ?? historyDisplayLabel(entry, project.tracks, effectName, t);
        const detail = entries.length > 1 ? t("redoV5.undone", { count: entries.length }) : describe(entry, entry, false);
        const time = historyClock(entry.timestamp);
        const action = t("redoV5.toHere");
        return <button type="button" key={entry.history_entry_id} className="hist-row hist-redo-row"
          disabled={busy || !project.can_redo} aria-label={`${action} · ${label}`}
          onClick={() => onRedo(redoSteps.slice(0, index + 1))}>
          <span className="hist-icon"><Icon name={entries.length > 1 ? "partner" : changeIcon(entry.diff.changes[0])} size={13} /></span>
          <span className="hist-text"><strong title={label}>{label}</strong><small title={detail}>{detail}</small></span>
          {time && <time className="hist-time" dateTime={new Date(entry.timestamp).toISOString()}>{time}</time>}
          <span className="hist-redo-action" aria-hidden="true">{action}</span>
        </button>;
      })}
    </div>}
    <div className="hist-current">{t("inspC.current")}</div>
    <div data-testid="history-session-list">
      {visibleRows.length === 0 && visiblePrior.length === 0 && redoRows.length === 0 && <p className="history-empty">{t("history.empty")}</p>}
      {visibleRows.map(({ entries, start, end, repeat }) => {
        const entry = entries[0];
        const group = entry.undo_group;
        if (!group) return renderRow(entry, entries.at(-1), repeat ? entries.length : 1, start);
        const matching = entries.filter(item => matches(item.actor.type));
        return <div key={entry.history_entry_id} className="hist-group" data-testid="history-group">
          <div className="hist-group-head"><Icon name="partner" size={13} />
            <strong title={group.label}>{group.label}</strong>
            <button type="button" disabled={busy || !project.can_undo} title={t("history.groupSummary", { count: steps.slice(0, end).flat().length })}
              onClick={() => onUndo(steps.slice(0, end))}>{t("inspC.undoGroup")}</button>
          </div>
          {matching.map((item, i) => renderRow(item, item, 1, i === 0 ? start : undefined))}
        </div>;
      })}
    </div>
    {redoHistory.length > 0 && <p className="hist-redo-warning">{t("redoV5.warning", { count: redoHistory.length })}</p>}
    {(visiblePrior.length > 0 || project.prior_history_truncated) && <>
      <button className="hist-prior-toggle" type="button" aria-controls={priorId} aria-expanded={priorOpen} onClick={() => setPriorOpen(open => !open)}>
        {t("history.priorTitle")} <small>{visiblePrior.length}</small><Icon name="chevronDown" size={14} />
      </button>
      <div id={priorId} hidden={!priorOpen} data-testid="history-prior-list">
        <p className="history-empty">{t("history.priorSubtitle")}</p>
        {project.prior_history_truncated && <p className="history-empty">{t("history.priorTruncated")}</p>}
        {visiblePrior.map((entry, index) => {
          const label = priorHistoryDisplayLabel(entry, t);
          return <div key={`${index}-${entry.history_entry_id}`} className="hist-row">
            <span className="hist-icon"><Icon name={entry.actor === "ai" ? "partner" : "user"} size={13} /></span>
            <div className="hist-text"><strong title={label}>{label}</strong>
              <small title={entry.command_kinds.join(", ")}>{t("history.revisionLabel", { revision: entry.revision })}</small></div>
            <span className="hist-time">{historyClock(entry.timestamp)}</span>
          </div>;
        })}
      </div>
    </>}
  </section>;
}
