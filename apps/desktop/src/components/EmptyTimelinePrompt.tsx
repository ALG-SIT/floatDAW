import { useI18n } from "../i18n";

export interface EmptyTimelinePromptProps {
  /** Called when the user clicks "Add an audio file" – routes to existing pick_audio_file flow */
  onImportFile: () => void;
  /** Called when the user clicks "Record from microphone" */
  onRecord: () => void;
  /** Called when the user clicks "Ask AI to get started" */
  onAskAI: () => void;
  /** Whether any operation is currently busy (disables buttons) */
  busy?: boolean;
}

/**
 * Displayed in the centre of the timeline when there are 0 tracks in the project.
 * Connects ONLY to existing, implemented entry points (chooseAndImportAudio, setContextTab).
 * No stub/placeholder functionality.
 */
export function EmptyTimelinePrompt({
  onImportFile,
  onRecord,
  onAskAI,
  busy = false,
}: EmptyTimelinePromptProps) {
  const { t } = useI18n();

  return (
    <div className="empty-timeline-prompt" data-testid="empty-timeline-prompt">
      <div className="empty-timeline-inner">
        <h2 className="empty-timeline-heading">{t("emptyTimeline.heading")}</h2>
        <p className="empty-timeline-sub">{t("emptyTimeline.subheading")}</p>

        <div className="empty-timeline-actions">
          <button
            className="empty-action-btn"
            disabled={busy}
            onClick={onRecord}
            data-testid="empty-timeline-record"
          >
            <span className="empty-action-icon" aria-hidden="true">●</span>
            <span className="empty-action-text">
              <strong>{t("emptyTimeline.record")}</strong>
              <small>{t("emptyTimeline.recordDetail")}</small>
            </span>
          </button>

          <button
            className="empty-action-btn"
            disabled={busy}
            onClick={onImportFile}
            data-testid="empty-timeline-import"
          >
            <span className="empty-action-icon" aria-hidden="true">＋</span>
            <span className="empty-action-text">
              <strong>{t("emptyTimeline.importFile")}</strong>
              <small>{t("emptyTimeline.importFileDetail")}</small>
            </span>
          </button>

          <button
            className="empty-action-btn"
            disabled={busy}
            onClick={onAskAI}
            data-testid="empty-timeline-ai"
          >
            <span className="empty-action-icon" aria-hidden="true">◇</span>
            <span className="empty-action-text">
              <strong>{t("emptyTimeline.aiHelp")}</strong>
              <small>{t("emptyTimeline.aiHelpDetail")}</small>
            </span>
          </button>
        </div>

        <p className="empty-timeline-drop">{t("emptyTimeline.drop")}</p>
      </div>
    </div>
  );
}
