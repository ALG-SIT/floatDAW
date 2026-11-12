import { useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import { latestAnnouncement, type ActivityEntry, type PartnerActivity } from "../partnerActivity";
import { MarkdownMessage } from "./MarkdownMessage";
import { Icon } from "./Icon";

type ActivityName =
  | "InspectProject" | "ReadNotes" | "FindSound" | "MeasureMix" | "WriteMusic" | "AdjustMix"
  | "ChooseInstrument" | "AddEffect" | "AdjustEffect" | "FindTools" | "ReadGuide" | "ReviewFindings"
  | "PrepareEdit" | "SavePreference" | "Planning" | "Working";

const TOOL_NAMES: Record<string, ActivityName> = {
  project_summary: "InspectProject",
  inspect_track: "InspectProject",
  read_notes: "ReadNotes",
  list_sounds: "FindSound",
  measure_mix: "MeasureMix",
  create_midi_part: "WriteMusic",
  write_notes: "WriteMusic",
  set_track_mix: "AdjustMix",
  set_instrument: "ChooseInstrument",
  add_effect: "AddEffect",
  set_effect_params: "AdjustEffect",
  find_tools: "FindTools",
  read_skill: "ReadGuide",
  read_observation: "ReviewFindings",
  edit_commands: "PrepareEdit",
  remember_preference: "SavePreference",
  update_plan: "Planning",
};

type Translate = (key: MessageKey, params?: Record<string, string | number>) => string;

/**
 * Activity for a tool outside the fixed set (tools found through find_tools). Read-only tools
 * look at the project; the rest change it. The name never reaches the screen.
 */
function activityFor(tool: string): ActivityName {
  if (TOOL_NAMES[tool]) return TOOL_NAMES[tool];
  if (tool.includes("tool")) return "FindTools";
  if (tool.includes("instrument")) return "ChooseInstrument";
  if (/^(get|list|inspect|query|describe|read|search|find)_/.test(tool)) return "InspectProject";
  if (/^(create|add|insert|write|set|update|remove|delete|move|load|apply|rename|split|duplicate)_/.test(tool)) return "PrepareEdit";
  return "Working";
}

/** Label for a tool step in its running, finished or failed form. */
export function stepLabel(tool: string, status: "running" | "ok" | "failed", t: Translate): string {
  const name = activityFor(tool);
  if (status === "running") return t(`partner.activity${name}` as MessageKey);
  return t(`partner.activity${status === "ok" ? "Done" : "Failed"}${name}` as MessageKey);
}

export function entryLabel(entry: Extract<ActivityEntry, { kind: "step" | "phase" }>, t: Translate): string {
  if (entry.kind === "step") return stepLabel(entry.tool, entry.status, t);
  if (entry.phase === "verifying") return t(entry.status === "running" ? "partner.activityVerifying" : "partner.activityDoneVerifying");
  return t(entry.status === "running" ? "partner.activitySettling" : "partner.activityDoneSettling");
}

function ThinkingBlock({ entry }: { entry: Extract<ActivityEntry, { kind: "thinking" }> }) {
  const { t } = useI18n();
  const [userOpen, setUserOpen] = useState<boolean | null>(null);
  const open = userOpen ?? entry.streaming;
  const bodyRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const node = bodyRef.current;
    if (node && entry.streaming) node.scrollTop = node.scrollHeight;
  }, [entry.text, entry.streaming, open]);
  return (
    <li className={`partner-activity-thinking${entry.streaming ? " is-live" : ""}`}>
      <button type="button" className="partner-activity-thinking-toggle" aria-expanded={open} onClick={() => setUserOpen(!open)}>
        <span className="partner-activity-chevron" aria-hidden="true"><Icon name="chevronDown" size={12} /></span>
        <span>{entry.streaming ? t("partner.activityThinking") : t("partner.activityThought")}</span>
      </button>
      {open && <div ref={bodyRef} className="partner-activity-thinking-body" data-testid="partner-thinking">{entry.text}</div>}
    </li>
  );
}

/**
 * Ordered record of what the Partner said and did during one run. Finished steps stay visible;
 * only the step that is running shows a spinner.
 */
export default function PartnerActivityTimeline({ activity }: { activity: PartnerActivity }) {
  const { t } = useI18n();
  const { entries } = activity;
  if (entries.length === 0) return null;
  const announcement = latestAnnouncement(entries);
  // Plain prose has no step marks to line up with, so it starts at the message edge.
  const proseOnly = entries.every(entry => entry.kind === "narration");
  // The closing prose is the answer itself; it reads from the message edge, not inside the step rail.
  const answerId = entries.at(-1)?.kind === "narration" ? entries.at(-1)!.id : null;
  return (
    <div className="partner-activity">
      <ol className={`partner-activity-list${proseOnly ? " is-prose-only" : ""}`} aria-label={t("partner.activityTimeline")}>
        {entries.map((entry) => {
          if (entry.kind === "thinking") return <ThinkingBlock key={entry.id} entry={entry} />;
          if (entry.kind === "narration") {
            return (
              <li key={entry.id} className={`partner-activity-narration${entry.streaming ? " is-streaming" : ""}${entry.id === answerId ? " is-answer" : ""}`}>
                <MarkdownMessage>{entry.text}</MarkdownMessage>
              </li>
            );
          }
          if (entry.kind === "notice") {
            return <li key={entry.id} className={`partner-activity-step is-${entry.status}`} data-status={entry.status}>
              <span className="partner-activity-mark" aria-hidden="true"><Icon name={entry.status === "running" ? "loader" : "record"} size={entry.status === "running" ? 12 : 7} /></span>
              <details className="partner-step-detail"><summary><span>{entry.title}</span><Icon name="chevronDown" size={14} /></summary><p>{entry.detail}</p></details>
            </li>;
          }
          const running = entry.status === "running";
          return (
            <li key={entry.id} className={`partner-activity-step is-${entry.status}`} data-status={entry.status}>
              <span className="partner-activity-mark" aria-hidden="true">
                <Icon name={running ? "loader" : "record"} size={running ? 12 : 7} />
              </span>
              <details className="partner-step-detail"><summary><span>{entry.kind === "step" && entry.label ? entry.label : entryLabel(entry, t)}{entry.kind === "step" && entry.target ? ` · ${entry.target}` : ""}{running ? "…" : ""}</span><Icon name="chevronDown" size={14} /></summary><p>{t(running ? "acp.stepRunning" : entry.status === "ok" ? "acp.stepCompleted" : "acp.stepFailed")}</p></details>
              {entry.kind === "step" && entry.detail && <p className="partner-activity-detail">{entry.detail}</p>}
            </li>
          );
        })}
      </ol>
      <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {announcement ? entryLabel(announcement.entry, t) : ""}
      </div>
    </div>
  );
}
