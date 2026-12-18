import { useEffect, useState } from "react";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import { refineStageKey, type RefineProgress as RefineProgressState } from "../refineProgress";
import { Icon } from "./Icon";

/** Finished stage names read as completed work, so the trailing ellipsis is dropped. */
function trimEllipsis(text: string): string {
  return text.replace(/[…]+$|\.{3}$/u, "").trimEnd();
}

/** What a refinement is doing right now: finished stages, the running one, elapsed seconds and a cancel button. */
export default function RefineProgress({ progress, onCancel }: { progress: RefineProgressState; onCancel: () => void }) {
  const { t } = useI18n();
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const seconds = Math.max(0, Math.floor((now - progress.startedAt) / 1000));
  const keys = progress.stages.flatMap((stage) => {
    const key = refineStageKey(stage);
    return key ? [key] : [];
  });
  const finished = keys.slice(0, -1);
  const running = keys.at(-1) ?? "partner.refineStageWaiting";
  return (
    <div className="refine-progress" role="status" aria-live="polite" data-testid="refine-progress">
      <ol className="partner-activity-list" aria-label={t("partner.activityTimeline")}>
        {finished.map((key, index) => (
          <li key={`${key}-${index}`} className="partner-activity-step is-ok">
            <span className="partner-activity-mark" aria-hidden="true"><Icon name="check" size={12} /></span>
            <span>{trimEllipsis(t(key as MessageKey))}</span>
          </li>
        ))}
        <li className="partner-activity-step is-running" aria-current="step">
          <span className="partner-activity-mark" aria-hidden="true"><span className="partner-activity-spinner" /></span>
          <span>{t(running as MessageKey)}</span>
        </li>
      </ol>
      <div className="refine-progress-footer">
        <small>{t("partner.refineElapsed", { seconds })}</small>
        <button type="button" className="secondary" onClick={onCancel}>{t("partner.refineCancel")}</button>
      </div>
    </div>
  );
}
