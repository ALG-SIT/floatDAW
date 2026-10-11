import { useI18n } from "../i18n";
import type { PartnerRun } from "../partnerArtifacts";

/** Small summary of what a Partner run changed and how it was verified. */
export default function PartnerRunSummary({ run }: { run: PartnerRun }) {
  const { t } = useI18n();
  if (run.edits.length === 0 && run.checks.length === 0) return null;
  const checkLabel = { pass: "partnerRun.checkPass", fail: "partnerRun.checkFail", unavailable: "partnerRun.checkUnavailable" } as const;
  return (
    <div className="partner-run-summary">
      {run.edits.length > 0 && (
        <details>
          <summary>{t("partnerRun.editsTitle", { count: run.edits.length })}</summary>
          <ul>{run.edits.map((edit, index) => <li key={index}>{edit.summary || edit.tool}</li>)}</ul>
        </details>
      )}
      {run.checks.length > 0 && (
        <div>
          <strong>{t("partnerRun.verifyTitle")}</strong>
          <ul className="partner-run-checks">
            {run.checks.map((check, index) => (
              <li key={index} className={`partner-check-${check.status}`} data-status={check.status}>
                <b>{t(checkLabel[check.status])}</b> {check.name}{check.detail ? ` · ${check.detail}` : ""}
              </li>
            ))}
          </ul>
        </div>
      )}
      {run.mode === "direct" && run.undoGroup && run.edits.length > 0 && (
        <small>
          {run.undoSteps !== null && (run.undoSteps > 1 || run.undoRevertsOtherEdits > 0)
            ? t("partnerRun.undoSteps", { steps: run.undoSteps, others: run.undoRevertsOtherEdits })
            : t("partnerRun.undoAll")}
        </small>
      )}
      {run.mode === "draft" && run.edits.length > 0 && <small>{t("partnerRun.draftNote")}</small>}
    </div>
  );
}
