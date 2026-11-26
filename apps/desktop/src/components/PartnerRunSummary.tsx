import { useI18n } from "../i18n";
import type { PartnerRun } from "../partnerArtifacts";
import type { DiffChange, HistoryEntry } from "../types";

function mixValue(payload: unknown): { type: string; value: number } | null {
  if (!payload || typeof payload !== "object" || !("value" in payload)) return null;
  const param = payload.value;
  if (!param || typeof param !== "object" || !("type" in param) || !("value" in param)) return null;
  return (param.type === "volume" || param.type === "pan") && typeof param.value === "number" && Number.isFinite(param.value)
    ? { type: param.type, value: param.value } : null;
}

function beforeAfter(change: DiffChange): string | null {
  const before = mixValue(change.before);
  const after = mixValue(change.after);
  if (!before || !after || before.type !== after.type) return null;
  const format = (value: number) => after.type === "volume" ? value.toFixed(1) : value === 0 ? "C" : `${value < 0 ? "L" : "R"}${Math.round(Math.abs(value) * 100)}`;
  return `${format(before.value)} → ${format(after.value)}${after.type === "volume" ? " dB" : ""}`;
}

export default function PartnerRunSummary({ run, history = [], onUndo }: {
  run: PartnerRun;
  history?: readonly HistoryEntry[];
  onUndo?: (group: string) => void;
}) {
  const { t } = useI18n();
  if (run.edits.length === 0) return null;
  const group = run.mode === "direct" ? run.undoGroup : null;
  const entries = group ? history.filter(entry => entry.undo_group?.id === group).reverse() : [];
  const count = entries.length ? entries.reduce((total, entry) => total + entry.diff.changes.length, 0) : run.edits.length;
  const canUndo = group && onUndo && history[0]?.undo_group?.id === group
    && history.slice(0, entries.length).every(entry => entry.undo_group?.id === group);
  return <div className="partner-run-summary">
    <div className="partner-changes-head">
      <strong>{t("partF.changes", { count })}</strong>
      {canUndo && <button type="button" className="secondary" onClick={() => onUndo(group)}>{t("partF.undo")}</button>}
    </div>
    <ul className="partner-changes-list">
      {entries.length ? entries.flatMap(entry => entry.diff.changes.map((change, index) => <li key={`${entry.history_entry_id}:${index}`}>
        <span>{entry.label}</span>{beforeAfter(change) && <span>{beforeAfter(change)}</span>}
      </li>)) : run.edits.map((edit, index) => <li key={index}><span>{edit.summary || edit.tool}</span></li>)}
    </ul>
    {group && !canUndo && history.length === 0 && <small>
      {run.undoSteps !== null && (run.undoSteps > 1 || run.undoRevertsOtherEdits > 0)
        ? t("partnerRun.undoSteps", { steps: run.undoSteps, others: run.undoRevertsOtherEdits })
        : t("partnerRun.undoAll")}
    </small>}
    {run.mode === "draft" && <small>{t("partnerRun.draftNote")}</small>}
  </div>;
}
