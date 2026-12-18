import { useI18n } from "../i18n";
import { historyClock } from "./HistoryList";

export interface SaveStatusProps {
  saving: boolean;
  capturing: boolean;
  hasUnsavedChanges: boolean;
  pluginStateIncomplete: boolean;
  /** 外部プラグインの状態だけが再生・録音中のため後回しになっている。 */
  pluginStateDeferred: boolean;
  /** このプロジェクトを最後に保存した時刻（ms）。不明なら null。 */
  savedAt: number | null;
  /**
   * 最後の保存からリビジョンが進んでいないか。バックエンドの `has_unsaved_changes` は
   * 延期中のプラグイン状態を含むため、曲そのものの未保存は保存時リビジョンとの比較で判定する。
   */
  songUnchangedSinceSave: boolean;
}

/** 保存状態の表示が「曲は保存済み」と「プラグイン設定は停止後」の二段になるか。 */
export function isSongSavedPluginDeferred(p: Pick<SaveStatusProps, "saving" | "capturing" | "pluginStateIncomplete" | "pluginStateDeferred" | "savedAt" | "songUnchangedSinceSave">) {
  return p.pluginStateDeferred && p.songUnchangedSinceSave && p.savedAt !== null && !p.saving && !p.capturing && !p.pluginStateIncomplete;
}

/** ステータスバーの保存表示。確定済みの曲と外部プラグイン状態を分けて示す。 */
export function SaveStatus(props: SaveStatusProps) {
  const { t } = useI18n();
  const { saving, capturing, hasUnsavedChanges, pluginStateIncomplete, pluginStateDeferred, savedAt } = props;
  const clock = savedAt === null ? null : historyClock(savedAt);
  const time = clock !== null && savedAt !== null ? <time dateTime={new Date(savedAt).toISOString()}>{clock}</time> : null;
  if (isSongSavedPluginDeferred(props)) {
    return (
      <div className="status-save status-save-split">
        <span role="status">{t("fbEngine.songSaved")}</span>
        {time}
        <span className="status-save-deferred" title={t("topbar.pluginStatePendingHelp")}>{t("fbEngine.pluginAfterStop")}</span>
      </div>
    );
  }
  const pending = hasUnsavedChanges || pluginStateIncomplete || pluginStateDeferred;
  const label = saving || capturing ? t("app.saving") : pluginStateIncomplete ? t("topbar.pluginStateIncomplete") : pluginStateDeferred ? t("topbar.pluginStatePending") : hasUnsavedChanges ? t("topbar.unsaved") : t("topbar.saved");
  const help = capturing ? t("topbar.pluginStateCapturingHelp") : pluginStateIncomplete ? t("topbar.pluginStateIncompleteHelp") : pluginStateDeferred ? t("topbar.pluginStatePendingHelp") : undefined;
  return (
    <div className="status-save">
      <span role="status" title={help} className={pending ? "status-save-pending" : undefined}>{label}</span>
      {!saving && !capturing && !pending && time}
    </div>
  );
}
