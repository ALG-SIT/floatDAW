import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import type { PreferenceItem } from "../partnerArtifacts";

/** Card that asks whether the Partner may remember a preference it noticed. */
export default function PreferenceCandidateCard({ candidate }: { candidate: PreferenceItem }) {
  const { t } = useI18n();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(candidate.text);
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<"remembered" | "forgotten" | null>(null);
  const [error, setError] = useState<string | null>(null);

  const review = async (approve: boolean, text?: string) => {
    setBusy(true);
    setError(null);
    try {
      await invoke("review_partner_memory", { id: candidate.id, approve, text: text ?? null });
      setOutcome(approve ? "remembered" : "forgotten");
      setEditing(false);
    } catch (reason) {
      setError(t("partnerMemory.failed", { message: String(reason) }));
    } finally {
      setBusy(false);
    }
  };

  if (outcome) {
    return (
      <div className="partner-memory-card" role="status">
        <small>{outcome === "remembered" ? t("partnerMemory.remembered") : t("partnerMemory.forgotten")}</small>
      </div>
    );
  }

  return (
    <div className="partner-memory-card" role="group" aria-label={t("partnerMemory.candidateTitle")}>
      <strong>{t("partnerMemory.candidateTitle")}</strong>
      {editing ? (
        <textarea
          aria-label={t("partnerMemory.textLabel")}
          value={draft}
          maxLength={280}
          rows={2}
          onChange={(event) => setDraft(event.target.value)}
        />
      ) : (
        <p className="partner-memory-text">{candidate.text}</p>
      )}
      <small>{candidate.scope.type === "global" ? t("partnerMemory.scopeGlobal") : t("partnerMemory.scopeProject")}</small>
      {candidate.evidence && <small className="partner-memory-evidence">{t("partnerMemory.evidence", { text: candidate.evidence })}</small>}
      <div className="partner-memory-actions">
        {editing ? (
          <>
            <button type="button" disabled={busy || !draft.trim()} onClick={() => void review(true, draft.trim())}>
              {t("partnerMemory.saveEdit")}
            </button>
            <button type="button" className="secondary" disabled={busy} onClick={() => { setEditing(false); setDraft(candidate.text); }}>
              {t("partnerMemory.cancel")}
            </button>
          </>
        ) : (
          <>
            <button type="button" disabled={busy} onClick={() => void review(true)}>{t("partnerMemory.remember")}</button>
            <button type="button" className="secondary" disabled={busy} onClick={() => setEditing(true)}>{t("partnerMemory.editAndRemember")}</button>
            <button type="button" className="secondary" disabled={busy} onClick={() => void review(false)}>{t("partnerMemory.forget")}</button>
          </>
        )}
      </div>
      {error && <p className="export-error" role="alert">{error}</p>}
    </div>
  );
}
