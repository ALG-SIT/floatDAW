import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { MarkdownMessage } from "./MarkdownMessage";

type SkillSummary = {
  id: string;
  name: string;
  description: string;
  version: string;
  child_skill_ids: string[];
  content_hash: string;
};

type ProductionRecord = {
  record_id: string;
  kind: "decision" | "note" | "measurement" | "event";
  summary: string;
  revision: number | null;
  references: string[];
  created_at_ms: number;
};

type ProductionSession = {
  session_id: string;
  revision: number;
  goal: string;
  constraints: string[];
  plan: string[];
  skill_versions: Record<string, string>;
  records: ProductionRecord[];
};

type BranchChange = {
  change_id: string;
  label: string;
  depends_on: string[];
  command_indices: number[];
  references: string[];
  produces: string[];
};

type WorkBranch = {
  branch_id: string;
  revision: number;
  session_id: string;
  base_revision: number;
  batch: { label: string; commands: unknown[] };
  changes: BranchChange[];
};

type ProjectOverview = {
  revision: number;
  sample_rate: number;
  length_samples: number;
};

type BranchPreview = {
  branch_id: string;
  base_revision: number;
  range: { start_sample: number; end_sample: number };
  preview: {
    fidelity: { status: string; warnings?: { code: string }[]; error?: string };
    analysis: {
      sample_rate: number;
      frames: number;
      loudness: { integrated_lufs: number | null; true_peak_dbtp: number } | null;
      spectrum: {
        bands: { low_db: number; low_mid_db: number; mid_db: number; high_mid_db: number; high_db: number };
        centroid_hz: number;
      } | null;
    };
  };
};

type ProductionPanelProps = {
  revision: number;
  disabled?: boolean;
  onStateChanged?: () => Promise<void>;
  embedded?: boolean;
  refreshToken?: number;
  preferredSessionId?: string;
  initialSessionId?: string;
  onSessionSelected?: (sessionId: string) => void;
  onPreferredSessionConsumed?: (sessionId: string) => void;
};

type Message = (english: string, japanese: string) => string;

const sectionStyle: React.CSSProperties = { display: "grid", gap: 8, paddingBlock: 10, borderBottom: "1px solid var(--line-soft)" };
const formStyle: React.CSSProperties = { display: "grid", gap: 8 };
const fieldStyle: React.CSSProperties = { display: "grid", gap: 4, minWidth: 0 };
const textAreaStyle: React.CSSProperties = { width: "100%", minHeight: 54, resize: "vertical" };

function dependencyClosure(changes: BranchChange[], selectedIds: string[]): string[] {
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

export { dependencyClosure };

async function agentCall<T>(method: string, params: Record<string, unknown>): Promise<T> {
  return invoke<T>("agent_call", { method, params });
}

function displayFidelity(fidelity: BranchPreview["preview"]["fidelity"]): string {
  if (fidelity.status === "degraded") {
    const warnings = fidelity.warnings?.map((warning) => warning.code).join(", ");
    return warnings ? `degraded: ${warnings}` : "degraded";
  }
  if (fidelity.status === "failed") return `failed${fidelity.error ? `: ${fidelity.error}` : ""}`;
  return fidelity.status;
}

/** Production session, skill reader, and purpose-based branch adoption panel. */
export function ProductionPanel({ revision, disabled = false, onStateChanged, embedded = false, refreshToken = 0, preferredSessionId, initialSessionId, onSessionSelected, onPreferredSessionConsumed }: ProductionPanelProps) {
  const { language } = useI18n();
  const ja = language === "ja";
  const message: Message = (en, jp) => ja ? jp : en;
  const [sessions, setSessions] = useState<ProductionSession[]>([]);
  const [sessionsReady, setSessionsReady] = useState(false);
  const [sessionId, setSessionId] = useState("");
  const [session, setSession] = useState<ProductionSession | null>(null);
  const [creatingSession, setCreatingSession] = useState(false);
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [skillId, setSkillId] = useState("production");
  const [skillContent, setSkillContent] = useState("");
  const [branches, setBranches] = useState<WorkBranch[]>([]);
  const [branchId, setBranchId] = useState("");
  const [branch, setBranch] = useState<WorkBranch | null>(null);
  const [selectedChangeIds, setSelectedChangeIds] = useState<string[]>([]);
  const [preview, setPreview] = useState<BranchPreview | null>(null);
  const [overview, setOverview] = useState<ProjectOverview | null>(null);
  const [mergedAtRevision, setMergedAtRevision] = useState<number | null>(null);
  const [goalDraft, setGoalDraft] = useState("");
  const [constraintsDraft, setConstraintsDraft] = useState("");
  const [planDraft, setPlanDraft] = useState("");
  const [recordDraft, setRecordDraft] = useState("");
  const [recordKind, setRecordKind] = useState<ProductionRecord["kind"]>("note");
  const [startSeconds, setStartSeconds] = useState(0);
  const [durationSeconds, setDurationSeconds] = useState(10);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const selectedSessionIdRef = useRef("");
  const latestPreferredSessionId = useRef(preferredSessionId);
  const latestInitialSessionId = useRef(initialSessionId);
  const latestRefreshToken = useRef(refreshToken);
  const initialRefreshToken = useRef(refreshToken);
  latestPreferredSessionId.current = preferredSessionId;
  latestInitialSessionId.current = initialSessionId;
  latestRefreshToken.current = refreshToken;
  const consumedPreferredSessionId = useRef<string | undefined>(undefined);
  const lastProcessedRefreshToken = useRef(refreshToken);
  const sharedRefreshGeneration = useRef(0);

  const updateSessionId = useCallback((next: string) => {
    selectedSessionIdRef.current = next;
    setSessionId(next);
    onSessionSelected?.(next);
  }, [onSessionSelected]);
  const manuallySelectSessionId = useCallback((next: string) => {
    sharedRefreshGeneration.current += 1;
    const abandonedPreferredId = latestPreferredSessionId.current;
    if (abandonedPreferredId) {
      consumedPreferredSessionId.current = abandonedPreferredId;
      onPreferredSessionConsumed?.(abandonedPreferredId);
    }
    updateSessionId(next);
  }, [onPreferredSessionConsumed, updateSessionId]);

  const call = useCallback(async <T,>(method: string, params: Record<string, unknown> = {}) => {
    return agentCall<T>(method, params);
  }, []);

  const refreshSessions = useCallback(async (preferredId?: string) => {
    const next = await call<ProductionSession[]>("list_production_sessions");
    setSessions(next);
    const selected = preferredId ?? selectedSessionIdRef.current;
    if (selected && next.some((item) => item.session_id === selected)) updateSessionId(selected);
    else updateSessionId(next[0]?.session_id ?? "");
  }, [call, updateSessionId]);

  useEffect(() => {
    let active = true;
    void Promise.all([
      call<ProductionSession[]>("list_production_sessions"),
      call<SkillSummary[]>("list_production_skills"),
      call<ProjectOverview>("get_project_overview"),
    ]).then(([nextSessions, nextSkills, nextOverview]) => {
      if (!active) return;
      setSessions(nextSessions);
      const initialPreferredId = latestPreferredSessionId.current;
      const selectedSessionId = initialPreferredId && nextSessions.some((item) => item.session_id === initialPreferredId)
        ? initialPreferredId
        : latestInitialSessionId.current && nextSessions.some((item) => item.session_id === latestInitialSessionId.current)
        ? latestInitialSessionId.current
        : nextSessions[0]?.session_id ?? "";
      updateSessionId(selectedSessionId);
      if (initialPreferredId && selectedSessionId === initialPreferredId) {
        consumedPreferredSessionId.current = initialPreferredId;
        onPreferredSessionConsumed?.(initialPreferredId);
      }
      setCreatingSession(nextSessions.length === 0);
      setSkills(nextSkills);
      setOverview(nextOverview);
      if (nextSkills.some((item) => item.id === "production")) setSkillId("production");
      const currentRefreshToken = latestRefreshToken.current;
      lastProcessedRefreshToken.current = currentRefreshToken === initialRefreshToken.current
        && initialPreferredId && selectedSessionId !== initialPreferredId && currentRefreshToken > 0
        ? currentRefreshToken - 1
        : initialRefreshToken.current;
      setSessionsReady(true);
      setError(null);
    }).catch((cause: unknown) => {
      if (active) {
        setError(String(cause));
        lastProcessedRefreshToken.current = initialRefreshToken.current;
        setSessionsReady(true);
      }
    });
    return () => { active = false; };
  }, [call, onPreferredSessionConsumed, updateSessionId]);

  useEffect(() => {
    if (!skillId) return;
    let active = true;
    void call<{ content: string }>("read_production_skill", { skill_id: skillId })
      .then((document) => { if (active) setSkillContent(document.content); })
      .catch((cause: unknown) => { if (active) setError(String(cause)); });
    return () => { active = false; };
  }, [call, skillId]);

  const refreshBranches = useCallback(async (ownerSessionId: string) => {
    const next = await call<WorkBranch[]>("list_work_branches", { session_id: ownerSessionId });
    setBranches(next);
    setBranchId((current) => next.some((item) => item.branch_id === current) ? current : next[0]?.branch_id ?? "");
  }, [call]);

  const refreshSharedState = useCallback(async (preferredId?: string) => {
    const generation = ++sharedRefreshGeneration.current;
    const isCurrent = () => generation === sharedRefreshGeneration.current;
    const [nextSessions, nextOverview] = await Promise.all([
      call<ProductionSession[]>("list_production_sessions"),
      call<ProjectOverview>("get_project_overview"),
    ]);
    if (!isCurrent()) return;
    setSessions(nextSessions);
    setOverview(nextOverview);
    const nextSessionId = preferredId && nextSessions.some((item) => item.session_id === preferredId)
      ? preferredId
      : nextSessions.some((item) => item.session_id === selectedSessionIdRef.current)
      ? selectedSessionIdRef.current
      : nextSessions[0]?.session_id ?? "";
    updateSessionId(nextSessionId);
    if (preferredId && nextSessionId === preferredId) {
      consumedPreferredSessionId.current = preferredId;
      onPreferredSessionConsumed?.(preferredId);
    }
    setCreatingSession(nextSessions.length === 0);
    if (!nextSessionId) {
      setSession(null);
      setBranches([]);
      setBranchId("");
      setBranch(null);
      setSelectedChangeIds([]);
      setPreview(null);
      return;
    }

    const [nextSession, nextBranches] = await Promise.all([
      call<ProductionSession>("get_production_session", { session_id: nextSessionId }),
      call<WorkBranch[]>("list_work_branches", { session_id: nextSessionId }),
    ]);
    if (!isCurrent()) return;
    setSession(nextSession);
    setPlanDraft(nextSession.plan.join("\n"));
    setBranches(nextBranches);
    const nextBranchId = nextBranches.some((item) => item.branch_id === branchId)
      ? branchId
      : nextBranches[0]?.branch_id ?? "";
    setBranchId(nextBranchId);
    if (!nextBranchId) {
      setBranch(null);
      setSelectedChangeIds([]);
      setPreview(null);
      return;
    }

    const nextBranch = await call<WorkBranch>("get_work_branch", { branch_id: nextBranchId });
    if (!isCurrent()) return;
    setBranch(nextBranch);
    setSelectedChangeIds((current) => current.filter((id) => nextBranch.changes.some((change) => change.change_id === id)));
    setPreview(null);
  }, [branchId, call, onPreferredSessionConsumed, updateSessionId]);

  const refreshSharedStateRef = useRef(refreshSharedState);
  useEffect(() => { refreshSharedStateRef.current = refreshSharedState; }, [refreshSharedState]);
  useEffect(() => {
    if (!sessionsReady || refreshToken === lastProcessedRefreshToken.current) return;
    lastProcessedRefreshToken.current = refreshToken;
    const newPreferredId = preferredSessionId && preferredSessionId !== consumedPreferredSessionId.current
      ? preferredSessionId
      : undefined;
    void refreshSharedStateRef.current(newPreferredId).catch((cause: unknown) => setError(String(cause)));
  }, [preferredSessionId, refreshToken, sessionsReady]);

  useEffect(() => {
    if (!sessionId) {
      setSession(null);
      setBranches([]);
      setBranch(null);
      setBranchId("");
      return;
    }
    let active = true;
    setBusy(true);
    void Promise.all([
      call<ProductionSession>("get_production_session", { session_id: sessionId }),
      call<WorkBranch[]>("list_work_branches", { session_id: sessionId }),
    ]).then(([nextSession, nextBranches]) => {
      if (!active) return;
      setSession(nextSession);
      setPlanDraft(nextSession.plan.join("\n"));
      setBranches(nextBranches);
      setBranchId((current) => nextBranches.some((item) => item.branch_id === current) ? current : nextBranches[0]?.branch_id ?? "");
      setError(null);
    }).catch((cause: unknown) => {
      if (active) setError(String(cause));
    }).finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, [call, sessionId]);

  useEffect(() => {
    setMergedAtRevision(null);
  }, [revision]);

  useEffect(() => {
    setMergedAtRevision(null);
  }, [branchId]);

  useEffect(() => {
    if (!branchId) {
      setBranch(null);
      setSelectedChangeIds([]);
      setPreview(null);
      return;
    }
    let active = true;
    void call<WorkBranch>("get_work_branch", { branch_id: branchId })
      .then((next) => {
        if (!active) return;
        setBranch(next);
        setSelectedChangeIds([]);
        setPreview(null);
      })
      .catch((cause: unknown) => { if (active) setError(String(cause)); });
    return () => { active = false; };
  }, [branchId, call]);

  const closureIds = useMemo(
    () => branch ? dependencyClosure(branch.changes, selectedChangeIds) : [],
    [branch, selectedChangeIds],
  );
  const staleBranch = Boolean(branch && (branch.base_revision !== revision || mergedAtRevision === revision));
  const closureLabels = useMemo(() => new Set(closureIds), [closureIds]);

  const run = useCallback(async (action: () => Promise<unknown>, success?: string) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await action();
      if (success) setNotice(success);
    } catch (cause) {
      setError(String(cause));
    } finally {
      try {
        await onStateChanged?.();
      } catch (cause) {
        setError((previous) => previous ?? String(cause));
      }
      setBusy(false);
    }
  }, [onStateChanged]);

  const updateSession = useCallback(async (appendRecords: ProductionRecord[] = []) => {
    if (!session) return;
    await call("update_production_session", {
      session_id: session.session_id,
      expected_session_revision: session.revision,
      goal: null,
      constraints: null,
      plan: planDraft.split("\n").map((item) => item.trim()).filter(Boolean),
      skill_versions: Object.fromEntries(skills.map((skill) => [skill.id, skill.version])),
      append_records: appendRecords,
    });
    const updated = await call<ProductionSession>("get_production_session", { session_id: session.session_id });
    setSession(updated);
    setPlanDraft(updated.plan.join("\n"));
    await refreshSessions(session.session_id);
  }, [call, planDraft, refreshSessions, session, skills]);

  const createSession = () => run(async () => {
    const created = await call<ProductionSession>("create_production_session", {
      goal: goalDraft.trim(),
      constraints: constraintsDraft.split("\n").map((item) => item.trim()).filter(Boolean),
    });
    await call("update_production_session", {
      session_id: created.session_id,
      expected_session_revision: created.revision,
      goal: null,
      constraints: null,
      plan: [],
      skill_versions: Object.fromEntries(skills.map((skill) => [skill.id, skill.version])),
      append_records: [],
    });
    setGoalDraft("");
    setConstraintsDraft("");
    await refreshSessions(created.session_id);
    setCreatingSession(false);
    setNotice(message("Production session created.", "制作セッションを作成しました。"));
  });

  const createBranch = () => {
    if (!session) return;
    void run(async () => {
      const fresh = await call<ProjectOverview>("get_project_overview");
      setOverview(fresh);
      if (fresh.revision !== revision) throw new Error(message("Project revision changed. Refresh the project before creating a branch.", "プロジェクトが更新されています。ブランチ作成前に状態を更新してください。"));
      const created = await call<WorkBranch>("create_work_branch", {
        session_id: session.session_id,
        base_revision: revision,
      });
      await refreshBranches(session.session_id);
      setBranchId(created.branch_id);
    }, message("Work branch created.", "作業ブランチを作成しました。"));
  };

  const toggleChange = (changeId: string, checked: boolean) => {
    setSelectedChangeIds((current) => checked
      ? [...new Set([...current, changeId])]
      : current.filter((id) => id !== changeId));
    setPreview(null);
  };

  const selectBranchChanges = () => {
    if (!branch || !session) return;
    void run(async () => {
      await call("select_branch_changes", {
        branch_id: branch.branch_id,
        expected_revision: revision,
        expected_branch_revision: branch.revision,
        change_ids: selectedChangeIds,
      });
    }, message("Selection and required dependencies are valid.", "選択項目と必要な依存関係を確認しました。"));
  };

  const renderBranch = () => {
    if (!branch) return;
    void run(async () => {
      const sampleRate = overview?.sample_rate ?? 48_000;
      const start = Math.max(0, Math.round(startSeconds * sampleRate));
      const requestedEnd = start + Math.max(1, Math.round(durationSeconds * sampleRate));
      const projectEnd = overview?.length_samples ?? requestedEnd;
      const end = Math.max(start + 1, Math.min(requestedEnd, Math.max(projectEnd, start + 1)));
      const result = await call<BranchPreview>("render_work_branch", {
        branch_id: branch.branch_id,
        expected_revision: revision,
        expected_branch_revision: branch.revision,
        change_ids: closureIds,
        range: { start_sample: start, end_sample: end },
      });
      setPreview(result);
    });
  };

  const mergeBranch = () => {
    if (!branch || staleBranch || selectedChangeIds.length === 0) return;
    void run(async () => {
      await call("merge_work_branch", {
        branch_id: branch.branch_id,
        expected_revision: revision,
        expected_branch_revision: branch.revision,
        change_ids: closureIds,
      });
      setMergedAtRevision(revision);
      await call<ProjectOverview>("get_project_overview").then(setOverview);
      await refreshBranches(sessionId);
    }, message("Selected changes were adopted.", "選択した変更を本体へ反映しました。"));
  };

  const addRecord = () => {
    if (!session || !recordDraft.trim()) return;
    const record: ProductionRecord = {
      record_id: crypto.randomUUID(),
      kind: recordKind,
      summary: recordDraft.trim(),
      revision,
      references: [],
      created_at_ms: Date.now(),
    };
    void run(async () => {
      await updateSession([record]);
      setRecordDraft("");
    }, message("Production note saved.", "制作記録を保存しました。"));
  };

  const sampleRate = overview?.sample_rate ?? 48_000;
  const analysis = preview?.preview.analysis;

  return (
    <section className={`ci-panel production-panel${embedded ? " is-embedded" : ""}`} style={{ flex: embedded ? "none" : "1 1 0", minHeight: 0, overflowY: embedded ? "visible" : "auto" }} data-testid="production-panel" aria-label={message("Production", "制作")}>
      <header className="ci-track-header">
        <h3>{message("Production", "制作")}</h3>
        <span className="ci-track-kind">{message(`Project revision ${revision}`, `プロジェクト revision ${revision}`)}</span>
        <button type="button" disabled={disabled || busy || !sessionsReady} onClick={() => void run(refreshSharedState, message("Production state refreshed.", "制作状態を更新しました。"))}>{message("Refresh", "更新")}</button>
      </header>

      {(error || notice) && <div className={error ? "analysis-banner danger" : "analysis-banner"} role={error ? "alert" : "status"}>{error ?? notice}</div>}

      <section className="ci-section" style={sectionStyle} aria-labelledby="production-session-heading">
        <h4 id="production-session-heading">{message("Production session", "制作セッション")}</h4>
        {sessions.length > 0 && (
          <label className="ci-label">
            {message("Session", "セッション")}
            <select aria-label={message("Production session", "制作セッション")} value={sessionId} disabled={disabled || busy} onChange={(event) => manuallySelectSessionId(event.target.value)}>
              {sessions.map((item) => <option key={item.session_id} value={item.session_id}>{item.goal}</option>)}
            </select>
          </label>
        )}
        {session && !creatingSession && <button type="button" disabled={disabled || busy} onClick={() => setCreatingSession(true)}>{message("New production session", "新しい制作セッション")}</button>}
        {(!session || creatingSession) && (
          <div className="production-form" style={formStyle}>
            <label style={fieldStyle}>{message("Goal", "目標")}<textarea style={textAreaStyle} aria-label={message("Goal", "目標")} value={goalDraft} onChange={(event) => setGoalDraft(event.target.value)} placeholder={message("Describe the song or production outcome", "楽曲や制作の目標を入力")}/></label>
            <label style={fieldStyle}>{message("Constraints", "制約")}<textarea style={textAreaStyle} aria-label={message("Constraints", "制約")} value={constraintsDraft} onChange={(event) => setConstraintsDraft(event.target.value)} placeholder={message("One constraint per line", "制約を1行ずつ入力")}/></label>
            <button type="button" disabled={disabled || busy || !sessionsReady || !goalDraft.trim()} onClick={() => void createSession()}>{message("Create session", "セッションを作成")}</button>
            {session && <button type="button" disabled={disabled || busy} onClick={() => setCreatingSession(false)}>{message("Cancel", "キャンセル")}</button>}
          </div>
        )}
        {session && !creatingSession && (
          <>
            <p><strong>{session.goal}</strong></p>
            {session.constraints.length > 0 && <p className="ci-label">{message("Constraints", "制約")}: {session.constraints.join(" · ")}</p>}
            <label className="production-form" style={fieldStyle}>{message("Production plan", "制作計画")}<textarea style={textAreaStyle} aria-label={message("Production plan", "制作計画")} value={planDraft} disabled={disabled || busy} onChange={(event) => setPlanDraft(event.target.value)} placeholder={message("One step per line", "工程を1行ずつ入力")}/></label>
            <button type="button" disabled={disabled || busy || planDraft === session.plan.join("\n")} onClick={() => void run(() => updateSession(), message("Plan saved.", "計画を保存しました。"))}>{message("Save plan", "計画を保存")}</button>
            <div className="production-form" style={formStyle}>
              <label>{message("Record type", "記録の種類")}<select value={recordKind} disabled={disabled || busy} onChange={(event) => setRecordKind(event.target.value as ProductionRecord["kind"])}>
                <option value="note">{message("Note", "メモ")}</option><option value="decision">{message("Decision", "判断")}</option><option value="measurement">{message("Measurement", "測定")}</option><option value="event">{message("Progress", "進捗")}</option>
              </select></label>
              <label style={fieldStyle}>{message("Production record", "制作記録")}<textarea style={textAreaStyle} aria-label={message("Production record", "制作記録")} value={recordDraft} disabled={disabled || busy} onChange={(event) => setRecordDraft(event.target.value)} /></label>
              <button type="button" disabled={disabled || busy || !recordDraft.trim()} onClick={addRecord}>{message("Add record", "記録を追加")}</button>
            </div>
            {session.records.length > 0 && <ol className="production-records">{[...session.records].reverse().map((record) => <li key={record.record_id}><strong>{record.kind}</strong> · {record.summary}<small>{record.revision === null ? "" : ` · r${record.revision}`}</small></li>)}</ol>}
            <button type="button" disabled={disabled || busy} onClick={createBranch}>{message("Create work branch", "作業ブランチを作成")}</button>
          </>
        )}
      </section>

      <details className="ci-section production-skill-details" style={sectionStyle} aria-labelledby="production-skill-heading" open={!embedded}>
        <summary><h4 id="production-skill-heading">{message("Production skills", "制作Skills")}</h4></summary>
        <label className="ci-label">{message("Skill", "Skill")}
          <select aria-label={message("Production skill", "制作Skill")} value={skillId} disabled={disabled || skills.length === 0} onChange={(event) => setSkillId(event.target.value)}>
            {skills.map((skill) => <option key={skill.id} value={skill.id}>{skill.name}</option>)}
          </select>
        </label>
        {skills.find((skill) => skill.id === skillId) && <small>{skills.find((skill) => skill.id === skillId)?.description} · v{skills.find((skill) => skill.id === skillId)?.version}</small>}
        {skillContent && <article className="production-skill-document" style={{ maxHeight: embedded ? "none" : 280, overflowY: embedded ? "visible" : "auto", padding: 8, border: "1px solid var(--line-soft)", borderRadius: 6 }}><MarkdownMessage>{skillContent.replace(/^---[\s\S]*?---\s*/, "")}</MarkdownMessage></article>}
      </details>

      {session && <section className="ci-section" style={sectionStyle} aria-labelledby="production-branch-heading">
        <h4 id="production-branch-heading">{message("Work branches and selective adoption", "作業ブランチと部分採用")}</h4>
        {branches.length === 0 ? <p>{message("No branches yet. Create one to explore edits before adopting them.", "ブランチはまだありません。変更を試すには作業ブランチを作成してください。")}</p> : (
          <>
            <label className="ci-label">{message("Branch", "ブランチ")}
              <select aria-label={message("Work branch", "作業ブランチ")} value={branchId} disabled={disabled || busy} onChange={(event) => setBranchId(event.target.value)}>
                {branches.map((item) => <option key={item.branch_id} value={item.branch_id}>{item.batch.label} · r{item.base_revision}</option>)}
              </select>
            </label>
            {branch && <>
              {staleBranch && <p role="alert">{mergedAtRevision === revision
                ? message("This branch was already adopted. Create a fresh branch for further edits.", "このブランチはすでに反映済みです。追加編集には新しいブランチを作成してください。")
                : message(`This branch is based on revision ${branch.base_revision}; current revision is ${revision}. Create a fresh branch before rendering or merging.`, `このブランチはrevision ${branch.base_revision}を基準にしています。現在はrevision ${revision}です。レンダーや反映の前に新しいブランチを作成してください。`)}</p>}
              <fieldset disabled={disabled || busy || staleBranch} style={{ display: "grid", gap: 8, minWidth: 0 }}>
                <legend>{message("Select changes to adopt", "反映する変更を選択")}</legend>
                {branch.changes.map((change) => {
                  const required = closureLabels.has(change.change_id) && !selectedChangeIds.includes(change.change_id);
                  const checked = selectedChangeIds.includes(change.change_id) || closureLabels.has(change.change_id);
                  return <label key={change.change_id} className="production-change" style={{ display: "grid", gridTemplateColumns: "auto minmax(0, 1fr)", gap: 8, alignItems: "start" }}>
                    <input type="checkbox" checked={checked} onChange={(event) => toggleChange(change.change_id, event.target.checked)} />
                    <span>{change.label}{required && <small> · {message("required dependency", "依存変更")}</small>}
                      {change.depends_on.length > 0 && <small>{message("Depends on", "依存先")}: {change.depends_on.map((id) => branch.changes.find((item) => item.change_id === id)?.label ?? id).join(", ")}</small>}
                    </span>
                  </label>;
                })}
              </fieldset>
              {closureIds.length > 0 && <p className="ci-label">{message("Including required changes", "依存関係により含まれる変更")}: {closureIds.map((id) => branch.changes.find((item) => item.change_id === id)?.label ?? id).join(" · ")}</p>}
              <button type="button" disabled={disabled || busy || staleBranch || selectedChangeIds.length === 0} onClick={selectBranchChanges}>{message("Validate selection", "選択を検証")}</button>
              <div className="production-range" style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
                <label style={fieldStyle}>{message("Start (seconds)", "開始位置（秒）")}<input type="number" min="0" step="1" value={startSeconds} disabled={disabled || busy || staleBranch} onChange={(event) => setStartSeconds(Math.max(0, Number(event.target.value) || 0))}/></label>
                <label style={fieldStyle}>{message("Duration (seconds)", "長さ（秒）")}<input type="number" min="0.1" max="60" step="1" value={durationSeconds} disabled={disabled || busy || staleBranch} onChange={(event) => setDurationSeconds(Math.max(0.1, Math.min(60, Number(event.target.value) || 0.1)))}/></label>
                <small>{message(`Project sample rate: ${sampleRate} Hz`, `プロジェクトのサンプルレート: ${sampleRate} Hz`)}</small>
              </div>
              <div className="production-actions">
                <button type="button" disabled={disabled || busy || staleBranch || closureIds.length === 0} onClick={renderBranch}>{message("Render selected changes", "選択した変更をレンダー")}</button>
                <button type="button" disabled={disabled || busy || staleBranch || selectedChangeIds.length === 0} onClick={mergeBranch}>{message("Adopt selected changes", "選択した変更を反映")}</button>
              </div>
              {preview && <section className="production-preview" style={{ display: "grid", gap: 4, padding: 8, border: "1px solid var(--line-soft)", borderRadius: 6 }} aria-label={message("Branch render analysis", "ブランチのレンダー解析")}>
                <h5>{message("Render analysis", "レンダー解析")}</h5>
                <p>{message("Fidelity", "再現品質")}: <strong>{displayFidelity(preview.preview.fidelity)}</strong></p>
                <p>{message("Range", "範囲")}: {preview.range.start_sample}–{preview.range.end_sample} · {preview.preview.analysis.frames} {message("frames", "フレーム")}</p>
                <p>{message("Integrated loudness", "統合ラウドネス")}: {analysis?.loudness?.integrated_lufs?.toFixed(1) ?? "n/a"} LUFS · {message("True peak", "トゥルーピーク")}: {analysis?.loudness?.true_peak_dbtp.toFixed(1) ?? "n/a"} dBTP</p>
                {analysis?.spectrum && <p>{message("Spectrum centroid", "スペクトル重心")}: {analysis.spectrum.centroid_hz.toFixed(0)} Hz · {message("Bands", "帯域")}: {Object.values(analysis.spectrum.bands).map((value) => value.toFixed(1)).join(" / ")} dB</p>}
                <small>{message("Compare measurements with listening; numbers alone do not establish musical quality.", "数値だけでは音楽的な品質は判断できません。試聴と合わせて比較してください。")}</small>
              </section>}
            </>}
          </>
        )}
      </section>}
    </section>
  );
}
