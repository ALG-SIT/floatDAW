import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import type { PreferenceItem } from "../partnerArtifacts";

/** Settings list of the preferences the AI Partner remembers, with deletion. */
export default function PartnerMemorySettings() {
  const { t } = useI18n();
  const [items, setItems] = useState<PreferenceItem[]>([]);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const list = await invoke<PreferenceItem[]>("list_partner_memory");
      setItems(Array.isArray(list) ? list : []);
      setError(null);
    } catch (reason) {
      setError(t("partnerMemory.failed", { message: String(reason) }));
    }
  }, [t]);

  useEffect(() => { void load(); }, [load]);

  const act = async (id: string, approve: boolean) => {
    try {
      const list = await invoke<PreferenceItem[]>("review_partner_memory", { id, approve, text: null });
      setItems(Array.isArray(list) ? list : []);
      setError(null);
    } catch (reason) {
      setError(t("partnerMemory.failed", { message: String(reason) }));
    }
  };

  return (
    <fieldset className="ai-routing-settings partner-memory-settings">
      <legend>{t("partnerMemory.settingsTitle")}</legend>
      <small className="settings-hint">{t("partnerMemory.settingsHint")}</small>
      {items.length === 0 ? (
        <p className="settings-empty">{t("partnerMemory.settingsEmpty")}</p>
      ) : (
        <ul className="partner-memory-list">
          {items.map((item) => (
            <li key={item.id} data-status={item.status}>
              <div>
                <span>{item.text}</span>
                <small className="settings-hint">
                  {item.status === "approved" ? t("partnerMemory.statusApproved") : t("partnerMemory.statusCandidate")}
                  {" · "}
                  {item.scope.type === "global" ? t("partnerMemory.scopeGlobal") : t("partnerMemory.scopeProject")}
                </small>
              </div>
              <span>
                {item.status === "candidate" && (
                  <button type="button" className="secondary" onClick={() => void act(item.id, true)}>{t("partnerMemory.remember")}</button>
                )}
                <button type="button" className="secondary danger" onClick={() => void act(item.id, false)}>{t("partnerMemory.forget")}</button>
              </span>
            </li>
          ))}
        </ul>
      )}
      {error && <p className="export-error" role="alert">{error}</p>}
    </fieldset>
  );
}
