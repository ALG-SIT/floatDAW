import { useId, useState } from "react";
import { useI18n } from "../i18n";
import { useModalFocus } from "../useModalFocus";
import { CloseButton } from "./CloseButton";
import { formatBpm, type ImportTempoSource, type TempoChoice } from "../fileImport";
import type { MessageKey } from "../locales/en";
import "./ImportTempoDialog.css";

const SOURCE_LABELS: Record<ImportTempoSource, MessageKey> = {
  acid_chunk: "importTempo.sourceAcid",
  apple_loop: "importTempo.sourceAppleLoop",
  tag: "importTempo.sourceTag",
  file_name: "importTempo.sourceFileName",
  midi_file: "importTempo.sourceMidi",
};

/** The user's answer: a tempo to adopt, keep the project tempo, or cancel the import. */
export type ImportTempoDecision = { kind: "adopt"; choice: TempoChoice } | { kind: "keep" } | { kind: "cancel" };

export interface ImportTempoDialogProps {
  choices: TempoChoice[];
  projectBpm: number | null;
  onDecide: (decision: ImportTempoDecision) => void;
}

/** Asks whether the project should take the tempo the imported files declare. */
export function ImportTempoDialog({ choices, projectBpm, onDecide }: ImportTempoDialogProps) {
  const { t } = useI18n();
  const id = useId();
  const [selected, setSelected] = useState(0);
  const cancel = () => onDecide({ kind: "cancel" });
  const { dialogRef, onKeyDown } = useModalFocus({ onEscape: cancel });

  return (
    <div className="export-dialog-backdrop import-tempo-backdrop" onMouseDown={(event) => { if (event.target === event.currentTarget) cancel(); }}>
      <div ref={dialogRef} className="export-dialog-content import-tempo-dialog" role="dialog" aria-modal="true"
        aria-labelledby={`${id}-title`} aria-describedby={`${id}-body`} tabIndex={-1} onKeyDown={onKeyDown}>
        <div className="modal-header export-dialog-header">
          <h3 id={`${id}-title`}>{t("importTempo.title")}</h3>
          <CloseButton label={t("importTempo.cancel")} onClick={cancel} />
        </div>
        <p id={`${id}-body`} className="import-tempo-body">
          {projectBpm === null ? t("importTempo.body") : t("importTempo.bodyWithProject", { bpm: formatBpm(projectBpm) })}
        </p>
        <div className="import-tempo-options" role="radiogroup" aria-label={t("importTempo.title")}>
          {choices.map((choice, index) => {
            const { offer } = choice;
            const meter = offer.numerator && offer.denominator ? `${offer.numerator}/${offer.denominator}` : null;
            const changes = offer.later_tempo_changes + offer.later_meter_changes;
            return (
              <label key={choice.path} className="import-tempo-option">
                <input type="radio" name={`${id}-choice`} checked={selected === index} onChange={() => setSelected(index)} />
                <span className="import-tempo-option-main">
                  <strong>{t("importTempo.bpm", { bpm: formatBpm(offer.bpm) })}{meter && <span className="import-tempo-meter"> · {meter}</span>}</strong>
                  <span className="import-tempo-option-detail" title={choice.fileName}>
                    {choice.fileName} · {t(SOURCE_LABELS[offer.source])}
                    {changes > 0 && ` · ${t("importTempo.laterChanges", { count: changes })}`}
                  </span>
                </span>
              </label>
            );
          })}
        </div>
        <p className="import-tempo-note">{t("importTempo.note")}</p>
        <div className="export-actions">
          <button type="button" className="btn-cancel" onClick={() => onDecide({ kind: "keep" })}>{t("importTempo.keep")}</button>
          <button type="button" className="btn-confirm" onClick={() => onDecide({ kind: "adopt", choice: choices[selected] })}>{t("importTempo.adopt")}</button>
        </div>
      </div>
    </div>
  );
}
