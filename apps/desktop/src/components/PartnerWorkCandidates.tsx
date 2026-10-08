import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";

type ProductionSession = {
  session_id: string;
  revision: number;
  goal: string;
  constraints: string[];
  plan: string[];
};

export type BranchChange = {
  change_id: string;
  label: string;
  depends_on: string[];
};

type WorkBranch = {
  branch_id: string;
  revision: number;
  session_id: string;
  base_revision: number;
  batch: { label: string };
  changes: BranchChange[];
};

type ProjectOverview = { revision: number; sample_rate: number; length_samples: number };

type BranchPreview = {
  preview: {
    analysis: {
      loudness: { integrated_lufs: number | null; true_peak_dbtp: number } | null;
    };
  };
};

/** Expands selected change ids to their transitive dependencies, in stable branch order. */
export function dependencyClosure(changes: BranchChange[], selectedIds: string[]): string[] {
  const byId = new Map(changes.map((change) => [change.change_id, change]));
  const included = new Set<string>();
  const visit = (id: string) => {
    if (included.has(id)) return;
    included.add(id);
    for (const dependency of byId.get(id)?.depends_on ?? []) visit(dependency);
  };
  selectedIds.forEach(visit);
  return changes.filter((change) => included.has(change.change_id)).map((change) => change.change_id);
}

async function agentCall<T>(method: string, params: Record<string, unknown>): Promise<T> {
  return invoke<T>("agent_call", { method, params });
}

const PREVIEW_SECONDS = 30;

export interface PartnerWorkCandidatesProps {
  /** Production session the Partner created for this chat turn. */
  sessionId: string;
  revision: number;
  disabled?: boolean;
  /** Bumped after each Partner run so this card re-reads the shared session state. */
  refreshToken?: number;
  /** Called after a merge so the app re-projects the committed project state. */
  onStateChanged?: () => Promise<void>;
}

/**
 * Inline chat card for one Partner turn: the brief the AI derived from the request and any
 * alternative changes it left on work branches for selective adoption. Renders nothing when the
 * turn produced neither, so ordinary answers stay plain chat.
 */
export function PartnerWorkCandidates({ sessionId, revision, disabled = false, refreshToken = 0, onStateChanged }: PartnerWorkCandidatesProps) {
  const { t } = useI18n();
  const [session, setSession] = useState<ProductionSession | null>(null);
  const [branches, setBranches] = useState<WorkBranch[]>([]);
  const [error, setError] = useState<string | null>(null);

  const reload = useCallback(async () => {
    const [nextSession, listed] = await Promise.all([
      agentCall<ProductionSession>("get_production_session", { session_id: sessionId }),
      agentCall<WorkBranch[]>("list_work_branches", { session_id: sessionId }),
    ]);
    const detailed = await Promise.all(listed.map((item) => agentCall<WorkBranch>("get_work_branch", { branch_id: item.branch_id })));
    return { nextSession, detailed };
  }, [sessionId]);

  useEffect(() => {
    let active = true;
    reload()
      .then(({ nextSession, detailed }) => {
        if (!active) return;
        setSession(nextSession);
        setBranches(detailed.filter((branch) => branch.changes.length > 0));
        setError(null);
      })
      .catch(() => { if (active) setError(t("partner.work.loadFailed")); });
    return () => { active = false; };
  }, [reload, refreshToken, revision, t]);

  const hasBrief = Boolean(session && (session.constraints.length > 0 || session.plan.length > 0));
  if (!session && !error) return null;
  if (!hasBrief && branches.length === 0 && !error) return null;

  return (
    <div className="partner-work" data-testid="partner-work">
      {error && <p className="partner-work-error" role="alert">{error}</p>}
      {session && hasBrief && (
        <details className="partner-work-brief">
          <summary>{t("partner.work.brief")}</summary>
          <dl>
            <div><dt>{t("partner.work.goal")}</dt><dd>{session.goal}</dd></div>
            {session.constraints.length > 0 && (
              <div><dt>{t("partner.work.constraints")}</dt><dd><ul>{session.constraints.map((item) => <li key={item}>{item}</li>)}</ul></dd></div>
            )}
            {session.plan.length > 0 && (
              <div><dt>{t("partner.work.plan")}</dt><dd><ol>{session.plan.map((item, index) => <li key={`${index}:${item}`}>{item}</li>)}</ol></dd></div>
            )}
          </dl>
        </details>
      )}
      {[...branches].reverse().map((branch) => (
        <BranchCandidate
          key={branch.branch_id}
          branch={branch}
          revision={revision}
          disabled={disabled}
          onMerged={async () => {
            await onStateChanged?.();
            const { detailed } = await reload();
            setBranches(detailed.filter((item) => item.changes.length > 0));
          }}
        />
      ))}
    </div>
  );
}

function BranchCandidate({ branch, revision, disabled, onMerged }: {
  branch: WorkBranch;
  revision: number;
  disabled: boolean;
  onMerged: () => Promise<void>;
}) {
  const { t } = useI18n();
  const [selected, setSelected] = useState<string[]>(() => branch.changes.map((change) => change.change_id));
  const [busy, setBusy] = useState<"preview" | "merge" | null>(null);
  const [preview, setPreview] = useState<BranchPreview | null>(null);
  const [notice, setNotice] = useState<{ kind: "ok" | "error"; text: string } | null>(null);
  const [mergedAt, setMergedAt] = useState<number | null>(null);
  const closure = useMemo(() => dependencyClosure(branch.changes, selected), [branch.changes, selected]);
  const closureSet = useMemo(() => new Set(closure), [closure]);
  const stale = branch.base_revision !== revision;
  const merged = mergedAt !== null;
  const locked = disabled || busy !== null || stale || merged;

  const toggle = (id: string, checked: boolean) => {
    setPreview(null);
    setSelected((current) => checked ? [...new Set([...current, id])] : current.filter((item) => item !== id));
  };

  const renderPreview = async () => {
    setBusy("preview");
    setNotice(null);
    try {
      const overview = await agentCall<ProjectOverview>("get_project_overview", {});
      const end = Math.max(1, Math.min(overview.length_samples || 1, PREVIEW_SECONDS * overview.sample_rate));
      const result = await agentCall<BranchPreview>("render_work_branch", {
        branch_id: branch.branch_id,
        expected_revision: revision,
        expected_branch_revision: branch.revision,
        change_ids: closure,
        range: { start_sample: 0, end_sample: end },
      });
      setPreview(result);
    } catch {
      setNotice({ kind: "error", text: t("partner.work.previewFailed") });
    } finally {
      setBusy(null);
    }
  };

  const merge = async () => {
    setBusy("merge");
    setNotice(null);
    try {
      await agentCall("merge_work_branch", {
        branch_id: branch.branch_id,
        expected_revision: revision,
        expected_branch_revision: branch.revision,
        change_ids: closure,
      });
      setMergedAt(revision);
      setNotice({ kind: "ok", text: t("partner.work.merged") });
      await onMerged();
    } catch {
      setNotice({ kind: "error", text: t("partner.work.mergeFailed") });
    } finally {
      setBusy(null);
    }
  };

  const loudness = preview?.preview.analysis.loudness;

  return (
    <section className={`partner-work-candidate${stale && !merged ? " is-stale" : ""}`} aria-label={branch.batch.label}>
      <header>
        <strong>{branch.batch.label}</strong>
        <small>{t("partner.work.candidateCount", { count: branch.changes.length })}</small>
      </header>
      {stale && !merged && <p className="partner-work-hint">{t("partner.work.stale")}</p>}
      <fieldset disabled={locked}>
        <legend className="sr-only">{t("partner.work.choose")}</legend>
        {branch.changes.map((change) => {
          const checked = closureSet.has(change.change_id);
          const required = checked && !selected.includes(change.change_id);
          return (
            <label key={change.change_id} className="partner-work-change">
              <input type="checkbox" checked={checked} onChange={(event) => toggle(change.change_id, event.target.checked)} />
              <span>{change.label}{required && <small>{t("partner.work.required")}</small>}</span>
            </label>
          );
        })}
      </fieldset>
      {loudness && (
        <p className="partner-work-preview" role="status">
          {t("partner.work.previewResult", {
            lufs: loudness.integrated_lufs === null ? "—" : loudness.integrated_lufs.toFixed(1),
            peak: loudness.true_peak_dbtp.toFixed(1),
          })}
        </p>
      )}
      {notice && <p className={notice.kind === "error" ? "partner-work-error" : "partner-work-ok"} role={notice.kind === "error" ? "alert" : "status"}>{notice.text}</p>}
      {!merged && !stale && (
        <div className="partner-work-actions">
          <button type="button" className="secondary" disabled={locked || closure.length === 0} aria-busy={busy === "preview"} onClick={() => void renderPreview()}>
            {busy === "preview" ? t("partner.work.previewing") : t("partner.work.preview")}
          </button>
          <button type="button" disabled={locked || closure.length === 0} aria-busy={busy === "merge"} onClick={() => void merge()}>
            {t("partner.work.adopt", { count: closure.length })}
          </button>
        </div>
      )}
    </section>
  );
}
