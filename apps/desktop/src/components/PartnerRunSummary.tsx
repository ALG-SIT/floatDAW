import { useI18n } from "../i18n";
import type { PartnerRun } from "../partnerArtifacts";

/** Undo and draft notes for a Partner run; what it did is shown live in the activity timeline. */
export default function PartnerRunSummary({ run }: { run: PartnerRun }) {
  const { t } = useI18n();
  if (run.edits.length === 0) return null;
  return (
    <div className="partner-run-summary">
      {run.mode === "direct" && run.undoGroup && (
        <small>
          {run.undoSteps !== null && (run.undoSteps > 1 || run.undoRevertsOtherEdits > 0)
            ? t("partnerRun.undoSteps", { steps: run.undoSteps, others: run.undoRevertsOtherEdits })
            : t("partnerRun.undoAll")}
        </small>
      )}
      {run.mode === "draft" && <small>{t("partnerRun.draftNote")}</small>}
    </div>
  );
}
