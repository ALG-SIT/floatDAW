import { useI18n } from "../i18n";
import type { PluginScanStatus } from "../types";

export function PluginScanNotice({ status }: { status: PluginScanStatus | null }) {
  const { t } = useI18n();
  if (!status || (status.phase !== "timed_out" && !status.stop_reason)) return null;
  const reasons = {
    no_progress: "plugins.stopNoProgress",
    discovery_timeout: "plugins.stopDiscoveryTimeout",
    lock_timeout: "plugins.stopLockTimeout",
    worker_failed: "plugins.stopWorkerFailed",
  } as const;
  return <div role="status" className="plugins-banner" data-testid="plugin-scan-notice">
    {status.worker_running && <span>{status.stage === "discovering" ? t("plugins.discoveryWaiting") : t("plugins.passProgress", { pass: status.pass_index })} </span>}
    {status.stop_reason && <span>{t(reasons[status.stop_reason])} </span>}
    {status.remaining_bundles != null && <span>{t("plugins.remainingBundles", { count: status.remaining_bundles })} </span>}
    {(status.worker_running || status.stop_reason) && <span>{t("plugins.reopenAfterScan")}</span>}
  </div>;
}
