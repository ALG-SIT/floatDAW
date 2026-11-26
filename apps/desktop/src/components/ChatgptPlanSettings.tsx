import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";

export type ChatgptPlanStatus = { signedIn: boolean; email: string | null; planAllowed: boolean; welcomeShown: boolean };

/** Opens the fixed ChatGPT usage URL in the system browser. */
export function manageChatgptUsage() { return invoke("open_chatgpt_usage"); }

export function ChatgptPlanSettings() {
  const { t } = useI18n();
  const [status, setStatus] = useState<ChatgptPlanStatus | null>(null);
  const [pending, setPending] = useState(false);
  const [signingIn, setSigningIn] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const attempt = useRef<{ cancelling: boolean } | null>(null);
  useEffect(() => {
    let active = true;
    invoke<ChatgptPlanStatus>("chatgpt_plan_status").then(value => { if (active && !attempt.current) setStatus(value); }).catch(() => { if (active && !attempt.current) setError(t("chatgptPlan.error")); });
    return () => { active = false; };
  }, [t]);
  useEffect(() => () => {
    const current = attempt.current;
    attempt.current = null;
    if (current && !current.cancelling) {
      void invoke("chatgpt_plan_cancel_sign_in").catch(() => {});
    }
  }, []);
  const signIn = async (reconsent: boolean) => {
    if (attempt.current) return;
    const current = { cancelling: false };
    attempt.current = current;
    setPending(true); setSigningIn(true); setError(null);
    try {
      const value = await invoke<ChatgptPlanStatus>("chatgpt_plan_sign_in", { reconsent });
      if (current === attempt.current) setStatus(value);
    } catch { if (current === attempt.current && !current.cancelling) setError(t("chatgptPlan.error")); }
    finally {
      if (current === attempt.current) {
        attempt.current = null;
        setPending(false); setSigningIn(false);
      }
    }
  };
  const cancel = async () => {
    const current = attempt.current;
    if (!current || current.cancelling) return;
    current.cancelling = true;
    try { await invoke("chatgpt_plan_cancel_sign_in"); }
    catch {
      if (current === attempt.current) {
        current.cancelling = false;
        setError(t("chatgptPlan.error"));
      }
    }
  };
  const signOut = async () => {
    setPending(true); setError(null);
    try {
      const result = await invoke<{ remoteRevocationConfirmed: boolean }>("chatgpt_plan_sign_out");
      setStatus({ signedIn: false, email: null, planAllowed: false, welcomeShown: true });
      if (!result.remoteRevocationConfirmed) setError(t("chatgptPlan.revocationFailed"));
    } catch { setError(t("chatgptPlan.error")); }
    finally { setPending(false); }
  };
  const acknowledge = async () => {
    try { await invoke("chatgpt_plan_acknowledge_welcome"); setStatus(value => value ? { ...value, welcomeShown: true } : value); }
    catch { setError(t("chatgptPlan.error")); }
  };
  return <div className="export-field">
    <strong>{t("chatgptPlan.title")}</strong>
    <small>{t("chatgptPlan.description")}</small>
    {status && (status.signedIn ? <>
      {status.email && <span>{status.email}</span>}
      {!status.planAllowed && <><span>{t("chatgptPlan.notAllowed")}</span><button type="button" className="secondary" disabled={pending} onClick={() => void signIn(true)}>{t("chatgptPlan.reauthorize")}</button></>}
      <button type="button" className="secondary" disabled={pending} onClick={() => void signOut()}>{t("chatgptPlan.signOut")}</button>
      <button type="button" className="secondary" onClick={() => void manageChatgptUsage().catch(() => setError(t("chatgptPlan.error")))}>{t("chatgptPlan.manage")}</button>
    </> : <button type="button" disabled={pending} onClick={() => void signIn(false)}>{t("chatgptPlan.continue")}</button>)}
    {signingIn && <button type="button" className="secondary" onClick={() => void cancel()}>{t("chatgptPlan.cancel")}</button>}
    {error && <span role="alert">{error}</span>}
    {status?.signedIn && status.planAllowed && !status.welcomeShown && <div className="export-dialog-backdrop">
      <div className="export-dialog-content" role="dialog" aria-modal="true" aria-labelledby="chatgpt-plan-welcome">
        <h3 id="chatgpt-plan-welcome">{t("chatgptPlan.welcome")}</h3><p>{t("chatgptPlan.welcomeBody")}</p>
        <button type="button" onClick={() => void acknowledge()}>{t("chatgptPlan.gotIt")}</button>
      </div>
    </div>}
  </div>;
}
