import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { useI18n } from "../../i18n";
import "./app-update.css";

type UpdateStatus = {
  current_version: string;
  unavailable: "not_configured" | "unsupported" | "desktop_only" | null;
  offer: { version: string; notes: string | null; verified: boolean } | null;
};
type Action = "check" | "download" | "apply";

/** Manual application update; separate from ACP adapter maintenance. */
export function AppUpdateSettings({ disabled }: { disabled?: boolean }) {
  const { t } = useI18n();
  const [status, setStatus] = useState<UpdateStatus>();
  const [action, setAction] = useState<Action>();
  const [checked, setChecked] = useState(false);
  const [error, setError] = useState<unknown>();
  const invoked = useRef(false);

  useEffect(() => {
    let active = true;
    let retry: number | undefined;
    const refresh = () => void invoke<UpdateStatus>("app_update_status").then(
      (next) => { if (active) setStatus(next); },
      (failure: unknown) => {
        if (!active) return;
        if (failure === "busy") retry = window.setTimeout(refresh, 500);
        else setError("unavailable");
      },
    );
    refresh();
    return () => { active = false; window.clearTimeout(retry); };
  }, []);

  const offer = status?.offer;
  const run = async (next: Action) => {
    if (invoked.current || disabled || !status || status.unavailable) return;
    invoked.current = true;
    setAction(next);
    setError(undefined);
    try {
      if (next === "apply") {
        await invoke("apply_app_update", { version: offer?.version });
        // On success the native process is already exiting. Don't expose another action.
        return;
      }
      const updated = await invoke<UpdateStatus>(next === "check" ? "check_app_update" : "download_app_update");
      setStatus(updated);
      setChecked(true);
    } catch (failure) {
      if (next === "apply" || next === "check") {
        try { setStatus(await invoke<UpdateStatus>("app_update_status")); }
        catch { setStatus(undefined); }
      }
      setError(failure === "signature_failed" || failure === "project_busy" || failure === "save_failed"
        ? failure : next);
    }
    invoked.current = false;
    setAction(undefined);
  };

  const stateLabel = action === "apply" ? t("appUpdate.applying")
    : action === "check" ? t("appUpdate.checking")
    : action === "download" ? t("appUpdate.downloading")
    : offer?.verified ? t("appUpdate.ready")
    : offer ? t("appUpdate.available", { version: offer.version })
    : checked && !error ? t("appUpdate.current") : t("appUpdate.check");
  const errorMessage = error === "signature_failed" ? t("appUpdate.signatureFailed")
    : error === "project_busy" ? t("appUpdate.projectBusy")
    : error === "save_failed" ? t("appUpdate.saveFailed")
    : error === "check" ? t("appUpdate.checkFailed")
    : error === "download" ? t("appUpdate.downloadFailed")
    : error === "apply" ? t("appUpdate.installFailed")
    : error ? t("appUpdate.unavailable") : null;

  return <div className="settings-section app-update" id="settings-update-panel" role="tabpanel" aria-labelledby="settings-tab-update">
    <div className="app-update-version">
      <strong>Float DAW</strong>
      {status && <span>{t("appUpdate.version", { version: status.current_version })}</span>}
    </div>
    <p className="settings-page-lead">{t("appUpdate.source")}</p>
    <div className="app-update-card" aria-busy={!!action}>
      {status?.unavailable ? <p role="status">{t(status.unavailable === "not_configured"
        ? "appUpdate.notConfigured" : "appUpdate.unavailable")}</p>
        : <>
          <h3 role="status">{stateLabel}</h3>
          {!action && !offer && !checked && !error && <p>{t("appUpdate.manual")}</p>}
          {offer && <>
            {offer.verified && <p>{t("appUpdate.available", { version: offer.version })}</p>}
            {offer.notes && <p className="app-update-notes">{offer.notes}</p>}
          </>}
          {action && <progress aria-label={stateLabel} />}
          {errorMessage && <p role="alert" className="export-error">{errorMessage}</p>}
          {!action && status && <div className="export-actions">
            <button type="button" className="btn-confirm" disabled={disabled}
              onClick={() => void run(offer?.verified ? "apply" : offer ? "download" : "check")}>
              {t(offer?.verified ? "appUpdate.apply" : offer ? "appUpdate.download" : "appUpdate.check")}
            </button>
          </div>}
        </>}
    </div>
  </div>;
}
