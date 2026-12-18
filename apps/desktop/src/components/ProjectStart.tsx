import { AppIcon } from "./AppIcon";
import { Icon } from "./Icon";
import { CloseButton } from "./CloseButton";
import { useI18n } from "../i18n";
import { useEffect, useRef } from "react";

export interface ProjectStartProps {
  busy: boolean;
  onRecord: () => void;
  onBeat: () => void;
  onImport: () => void;
  onMix: () => void;
  onAskAI: () => void;
  onBlank: () => void;
  onGuidedTemplate: () => void;
  /** Dismiss the dialog without creating anything (× button and Escape). */
  onClose: () => void;
}

/** Purpose-first entry surface shown only for an initial empty project. */
export function ProjectStart({
  busy,
  onRecord,
  onBeat,
  onImport,
  onMix,
  onAskAI,
  onBlank,
  onGuidedTemplate,
  onClose,
}: ProjectStartProps) {
  const { t, th, isAdvanced } = useI18n();
  const dialogRef = useRef<HTMLElement>(null);
  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    dialogRef.current?.querySelector<HTMLButtonElement>(".project-start-grid button")?.focus();
    return () => previous?.focus();
  }, []);
  const options = [
    ["record", t("projectStart.record"), th("projectStart.recordDetail"), onRecord],
    ["instrument", t("projectStart.beat"), th("projectStart.beatDetail"), onBeat],
    ["fileAudio", t("projectStart.editAudio"), th("projectStart.editAudioDetail"), onImport],
    ["mix", t("projectStart.mix"), th("projectStart.mixDetail"), onMix],
    ["partner", t("projectStart.ai"), th("projectStart.aiDetail"), onAskAI],
    ["plus", t("projectStart.blank"), th("projectStart.blankDetail"), onBlank],
  ] as const;

  return (
    <div className="project-start-backdrop">
      <section ref={dialogRef} className="project-start" role="dialog" aria-modal="true" aria-labelledby="project-start-title" onKeyDown={(event) => {
        if (event.key === "Escape") { event.preventDefault(); onClose(); return; }
        if (event.key !== "Tab") return;
        const buttons = Array.from(dialogRef.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
        if (buttons.length === 0) return;
        if (event.shiftKey && document.activeElement === buttons[0]) { event.preventDefault(); buttons[buttons.length - 1].focus(); }
        else if (!event.shiftKey && document.activeElement === buttons[buttons.length - 1]) { event.preventDefault(); buttons[0].focus(); }
      }}>
        <CloseButton className="project-start-close" label={t("common.close")} onClick={onClose} />
        <AppIcon className="project-start-mark" />
        <p className="eyebrow">FLOAT</p>
        <h2 id="project-start-title">{t("projectStart.title")}</h2>
        {!isAdvanced && <p className="project-start-lead">{th("projectStart.lead")}</p>}
        <div className="project-start-grid">
          {options.map(([icon, label, detail, action]) => (
            <button key={label} data-testid={icon === "plus" ? "project-start-blank" : undefined} disabled={busy} onClick={action}>
              <Icon name={icon} size={22} />
              <strong>{label}</strong>
              {detail && <small>{detail}</small>}
            </button>
          ))}
        </div>
        <button className="project-start-template" disabled={busy} onClick={onGuidedTemplate}>
          <strong>{t("projectStart.guided")}</strong>
          {!isAdvanced && <span>{th("projectStart.guidedDetail")}</span>}
        </button>
        {!isAdvanced && <p className="project-start-footnote">{th("fbMode.projectStartSettingsHint")}</p>}
      </section>
    </div>
  );
}
