import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import type { ActivityEntry, PartnerActivity } from "../partnerActivity";
import { MarkdownMessage } from "./MarkdownMessage";
import { Icon } from "./Icon";

type ActivityName =
  | "InspectProject" | "ReadNotes" | "FindSound" | "MeasureMix" | "WriteMusic" | "AdjustMix"
  | "ChooseInstrument" | "AddEffect" | "AdjustEffect" | "FindTools" | "ReadGuide" | "ReviewFindings"
  | "PrepareEdit" | "Planning" | "Working";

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

/** Label for a tool step while it runs. The tool's own name never reaches the screen. */
export function stepLabel(tool: string, t: Translate): string {
  return t(`partner.activity${activityFor(tool)}` as MessageKey);
}

export function entryLabel(entry: Extract<ActivityEntry, { kind: "step" | "phase" }>, t: Translate): string {
  if (entry.kind === "step") return stepLabel(entry.tool, t);
  return t(entry.phase === "verifying" ? "partner.activityVerifying" : "partner.activitySettling");
}

/** The one line to show while the Partner works: the newest entry still in motion. */
function liveLabel(entries: ActivityEntry[], t: Translate): string | null {
  for (let i = entries.length - 1; i >= 0; i -= 1) {
    const entry = entries[i];
    if (entry.kind === "narration") continue;
    if (entry.kind === "thinking") {
      if (entry.streaming) return t("partner.activityThinking");
      continue;
    }
    if (entry.status !== "running") continue;
    if (entry.kind === "notice") return entry.title;
    return entry.kind === "step" && entry.label ? entry.label : entryLabel(entry, t);
  }
  return null;
}

/**
 * Reply text plus, while work is in motion, a single line naming the current step. Finished
 * steps, thinking, timings and tool details are never listed; once nothing runs the line is gone
 * and only the reply remains. `working` keeps a generic line up between steps of a live request.
 */
export default function PartnerActivityTimeline({ activity, working = false }: { activity: PartnerActivity; working?: boolean }) {
  const { t } = useI18n();
  const { entries } = activity;
  const prose = entries.filter((entry): entry is Extract<ActivityEntry, { kind: "narration" }> => entry.kind === "narration");
  // A failed notice is the only finished work that stays: it is the short reason a run stopped.
  const failures = entries.filter((entry): entry is Extract<ActivityEntry, { kind: "notice" }> => entry.kind === "notice" && entry.status === "failed");
  const writing = prose.some(entry => entry.streaming);
  const live = liveLabel(entries, t) ?? (working && !writing ? t("partner.activityIdle") : null);
  if (!prose.length && !failures.length && !live) return null;
  return (
    <div className="partner-activity" data-live={!!live}>
      {prose.map(entry => (
        <div key={entry.id} className={`partner-activity-narration${entry.streaming ? " is-streaming" : ""}`}>
          <MarkdownMessage>{entry.text}</MarkdownMessage>
        </div>
      ))}
      {failures.map(entry => (
        <p key={entry.id} className="partner-activity-failure" role="alert"><Icon name="triangle" size={13} /><span>{entry.title}</span></p>
      ))}
      {live && (
        <p className="partner-activity-live" role="status" aria-live="polite" aria-atomic="true">
          <Icon name="loader" size={13} /><span>{live.replace(/[….。]+$/u, "")}…</span>
        </p>
      )}
    </div>
  );
}
