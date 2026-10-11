/** Typed readers for the Partner's `plan_artifacts` (ADR-0110). */

export interface PlanArtifact {
  stage: string;
  status: string;
  content: unknown;
}

export interface PreferenceItem {
  id: string;
  text: string;
  scope: { type: "global" } | { type: "project"; project_key: string };
  evidence: string;
  run_id: string | null;
  created_at_ms: number;
  status: "candidate" | "approved";
}

export interface PartnerCheck {
  name: string;
  status: "pass" | "fail" | "unavailable";
  detail: string;
}

export interface PartnerRunEdit {
  tool: string;
  summary: string;
}

export interface PartnerRun {
  status: string;
  mode: "direct" | "draft";
  undoGroup: string | null;
  /** Undo presses back to the state before the request, when known. */
  undoSteps: number | null;
  /** Other edits those presses would also revert. */
  undoRevertsOtherEdits: number;
  edits: PartnerRunEdit[];
  checks: PartnerCheck[];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

/** Returns the pending preference candidate carried by a chat result, if any. */
export function preferenceCandidate(artifacts: PlanArtifact[] | undefined): PreferenceItem | null {
  const artifact = artifacts?.find((item) => item.stage === "preference_candidate");
  const content = artifact?.content;
  if (!isRecord(content) || typeof content.id !== "string" || typeof content.text !== "string") return null;
  return {
    id: content.id,
    text: content.text,
    scope: isRecord(content.scope) && content.scope.type === "project"
      ? { type: "project", project_key: String(content.scope.project_key ?? "") }
      : { type: "global" },
    evidence: typeof content.evidence === "string" ? content.evidence : "",
    run_id: typeof content.run_id === "string" ? content.run_id : null,
    created_at_ms: typeof content.created_at_ms === "number" ? content.created_at_ms : 0,
    status: "candidate",
  };
}

/** Returns the summary of a Partner run, or null when the result has none. */
export function partnerRun(artifacts: PlanArtifact[] | undefined): PartnerRun | null {
  const artifact = artifacts?.find((item) => item.stage === "partner_run");
  const content = artifact?.content;
  if (!artifact || !isRecord(content)) return null;
  const edits = Array.isArray(content.edits)
    ? content.edits.filter(isRecord).map((edit) => ({
        tool: String(edit.tool ?? ""),
        summary: String(edit.summary ?? ""),
      }))
    : [];
  const verification = isRecord(content.verification) ? content.verification : null;
  const checks: PartnerCheck[] = Array.isArray(verification?.checks)
    ? verification.checks.filter(isRecord).flatMap((check) => {
        const status = check.status;
        if (status !== "pass" && status !== "fail" && status !== "unavailable") return [];
        return [{ name: String(check.name ?? ""), status, detail: String(check.detail ?? "") }];
      })
    : [];
  return {
    status: artifact.status,
    mode: content.mode === "draft" ? "draft" : "direct",
    undoGroup: typeof content.undo_group === "string" ? content.undo_group : null,
    undoSteps: typeof content.undo_steps === "number" ? content.undo_steps : null,
    undoRevertsOtherEdits:
      typeof content.undo_reverts_other_edits === "number" ? content.undo_reverts_other_edits : 0,
    edits,
    checks,
  };
}
