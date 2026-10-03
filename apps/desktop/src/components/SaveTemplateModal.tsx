import { useCallback, useRef, useState } from "react";
import { Icon } from "./Icon";
import { useI18n } from "../i18n";
import { invoke } from "@tauri-apps/api/core";
import type { ProjectTemplateEntry } from "../types";
import { useModalFocus } from "../useModalFocus";

export interface SaveTemplateModalProps {
  onClose: () => void;
  onSaved?: (entry: ProjectTemplateEntry) => void;
}

export function SaveTemplateModal({ onClose, onSaved }: SaveTemplateModalProps) {
  const { t } = useI18n();
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const nameInputRef = useRef<HTMLInputElement>(null);
  const { dialogRef, onKeyDown } = useModalFocus({
    onEscape: busy ? undefined : onClose,
    initialFocusRef: nameInputRef,
  });

  const handleSubmit = useCallback(
    async (e: React.FormEvent) => {
      e.preventDefault();
      const trimmedName = name.trim();
      if (!trimmedName || busy) return;

      setBusy(true);
      dialogRef.current?.focus();
      setError(null);

      try {
        const entry = await invoke<ProjectTemplateEntry>("save_project_template", {
          name: trimmedName,
          description: description.trim(),
        });
        onSaved?.(entry);
        onClose();
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusy(false);
      }
    },
    [busy, description, name, onClose, onSaved],
  );

  return (
    <div
      className="save-template-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onClose();
      }}
      data-testid="save-template-backdrop"
    >
      <div
        ref={dialogRef}
        className="save-template-dialog"
        role="dialog"
        aria-modal="true"
        aria-busy={busy}
        aria-labelledby="save-template-title"
        onKeyDown={onKeyDown}
        data-testid="save-template-dialog"
        tabIndex={-1}
      >
        <div className="save-template-header">
          <h2 id="save-template-title">{t("template.saveTitle")}</h2>
          <button
            type="button"
            className="modal-close"
            disabled={busy}
            onClick={onClose}
            aria-label={t("settings.close")}
          >
            ✕
          </button>
        </div>

        <form onSubmit={handleSubmit} className="save-template-form">
          {error && (
            <div className="settings-error-banner" role="alert" aria-live="assertive">
              <Icon name="alert" size={18} />
              <span>{error}</span>
            </div>
          )}

          <div className="export-field save-template-field">
            <label htmlFor="save-template-name-input">
              {t("template.nameLabel")}
            </label>
            <input
              id="save-template-name-input"
              ref={nameInputRef}
              type="text"
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t("template.namePlaceholder")}
              maxLength={120}
              required
              disabled={busy}
              aria-describedby="save-template-name-hint"
            />
            <small id="save-template-name-hint">{name.length}/120</small>
          </div>

          <div className="export-field save-template-field">
            <label htmlFor="save-template-desc-input">
              {t("template.descriptionLabel")}
            </label>
            <textarea
              id="save-template-desc-input"
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              maxLength={2000}
              rows={3}
              disabled={busy}
              aria-describedby="save-template-description-hint"
            />
            <small id="save-template-description-hint">{description.length}/2000</small>
          </div>

          <div className="export-actions save-template-actions">
            <button
              type="button"
              className="startup-hub-btn"
              disabled={busy}
              onClick={onClose}
            >
              <span>{t("settings.close")}</span>
            </button>
            <button
              type="submit"
              className="btn-confirm"
              disabled={busy || !name.trim()}
            >
              {busy ? (
                <>
                  <Icon name="loader" size={14} />
                  <span>{t("template.saving")}</span>
                </>
              ) : (
                <span>{t("app.save")}</span>
              )}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
