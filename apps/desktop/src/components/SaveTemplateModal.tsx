import { useCallback, useEffect, useRef, useState } from "react";
import { Icon } from "./Icon";
import { useI18n } from "../i18n";
import { invoke } from "@tauri-apps/api/core";
import type { ProjectTemplateEntry } from "../types";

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

  useEffect(() => {
    nameInputRef.current?.focus();
  }, []);

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape" && !busy) {
      e.preventDefault();
      onClose();
    }
  };

  const handleSubmit = useCallback(
    async (e: React.FormEvent) => {
      e.preventDefault();
      const trimmedName = name.trim();
      if (!trimmedName || busy) return;

      setBusy(true);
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
      className="settings-overlay"
      role="dialog"
      aria-modal="true"
      aria-labelledby="save-template-title"
      onKeyDown={handleKeyDown}
      data-testid="save-template-dialog"
    >
      <div className="settings-dialog" style={{ maxWidth: 480 }}>
        <div className="settings-header">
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

        <form onSubmit={handleSubmit} style={{ display: "flex", flexDirection: "column", gap: 16 }}>
          {error && (
            <div className="settings-error-banner" role="alert">
              <Icon name="alert" size={18} />
              <span>{error}</span>
            </div>
          )}

          <div className="export-field">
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
            />
          </div>

          <div className="export-field">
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
              style={{
                width: "100%",
                boxSizing: "border-box",
                background: "var(--surface-2, #18181b)",
                border: "1px solid var(--border, #27272a)",
                borderRadius: 6,
                padding: "8px 10px",
                color: "inherit",
                fontFamily: "inherit",
                fontSize: 13,
                resize: "vertical",
              }}
            />
          </div>

          <div className="export-actions">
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
