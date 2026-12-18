import { Icon } from "./Icon";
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
  const { t, th, isAdvanced } = useI18n();

  return (
    <div className="empty-timeline-prompt" data-testid="empty-timeline-prompt">
      <div className="empty-timeline-inner">
        <h2 className="empty-timeline-heading">{t("emptyTimeline.heading")}</h2>
        {!isAdvanced && <p className="empty-timeline-sub">{th("emptyTimeline.subheading")}</p>}

        <div className="empty-timeline-actions">
          <button
            className="empty-action-btn"
            disabled={busy}
            onClick={onRecord}
            data-testid="empty-timeline-record"
          >
            <Icon name="record" size={20} />
            <span className="empty-action-text">
              <strong>{t("emptyTimeline.record")}</strong>
              {!isAdvanced && <small>{th("emptyTimeline.recordDetail")}</small>}
            </span>
          </button>

          <button
            className="empty-action-btn"
            disabled={busy}
            onClick={onImportFile}
            data-testid="empty-timeline-import"
          >
            <Icon name="fileAudio" size={20} />
            <span className="empty-action-text">
              <strong>{t("emptyTimeline.importFile")}</strong>
              {!isAdvanced && <small>{th("emptyTimeline.importFileDetail")}</small>}
            </span>
          </button>

          <button
            className="empty-action-btn"
            disabled={busy}
            onClick={onAskAI}
            data-testid="empty-timeline-ai"
          >
            <Icon name="partner" size={20} />
            <span className="empty-action-text">
              <strong>{t("emptyTimeline.aiHelp")}</strong>
              {!isAdvanced && <small>{th("emptyTimeline.aiHelpDetail")}</small>}
            </span>
          </button>
        </div>

        {!isAdvanced && <p className="empty-timeline-drop">{th("emptyTimeline.drop")}</p>}
      </div>
    </div>
  );
}
