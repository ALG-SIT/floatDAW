import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import { buildImportStages } from "../importProgress";

/** Every import stage in order: finished ones stay checked, the running one is highlighted. */
export default function ImportStageList({ stage }: { stage: string | undefined }) {
  const { t } = useI18n();
  const items = buildImportStages(stage);
  if (!stage) return null;
  return (
    <ol className="import-stages" aria-label={t("import.stagesLabel")}>
      {items.map((item) => (
        <li key={item.stage} className={`import-stage is-${item.status}`} aria-current={item.status === "current" ? "step" : undefined}>
          <span className="import-stage-mark" aria-hidden="true">{item.status === "done" ? "✓" : item.status === "current" ? "●" : "○"}</span>
          {t(`import.stage.${item.stage}` as MessageKey)}
        </li>
      ))}
    </ol>
  );
}
