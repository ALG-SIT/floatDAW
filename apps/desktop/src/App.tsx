import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useState,
} from "react";
import { initialUiState, reduceUiState } from "./state";
import Timeline from "./Timeline";
import type {
  Batch,
  ClipDetail,
  DesktopEvent,
  DesktopSemanticSummary,
  DesktopState,
  DiffChange,
  Draft,
  Fade,
  MediaIssue,
  MidiNote,
  ParameterMetadata,
  TrackDetail,
  ComparePreviewResult,
  PreviewResult,
  PluginHealthStatus,
  PluginHealthView,
} from "./types";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function actorLabel(actor: DesktopState["history"][number]["actor"]): string {
  return actor.type === "user" ? "User" : `AI · ${actor.session_id.slice(0, 8)}`;
}

function diffLine(change: DiffChange): string {
  const target = change.target.id
    ? `${change.target.type} ${change.target.id.slice(0, 8)}`
    : change.target.type;
  return `${change.operation} ${target}`;
}

function pluginHealthLabel(status: PluginHealthStatus): string {
  switch (status) {
    case "available":
      return "Available";
    case "bypassed_unhealthy":
      return "Bypassed";
    case "crashed":
      return "Not responding";
    case "unavailable":
      return "Unavailable";
    case "intentionally_closed":
      return "Closed";
  }
}

function pluginHealthDetail(status: PluginHealthStatus): string {
  switch (status) {
    case "available":
      return "running";
    case "bypassed_unhealthy":
      return "deadline miss, bypass active";
    case "crashed":
      return "crashed or hung, bypass active";
    case "unavailable":
      return "instantiate failed or missing";
    case "intentionally_closed":
      return "closed by host";
  }
}

function canRetryPlugin(status: PluginHealthStatus): boolean {
  return status === "crashed" || status === "unavailable";
}

export const MAX_PARALLEL_PROPOSALS_PER_INTENT = 3;
export const MAX_PREVIEW_CACHE_ENTRIES = 3;
export const MAX_PREVIEW_CACHE_BYTES = 512 * 1024 * 1024;

export function proposalBranchKey(draft: Draft): string {
  return draft.intent_ref ?? draft.draft_id;
}

export function selectParallelProposalDrafts(drafts: Draft[]): Draft[] {
  const selected: Draft[] = [];
  const counts = new Map<string, number>();
  for (const draft of drafts) {
    const branch = proposalBranchKey(draft);
    const count = counts.get(branch) ?? 0;
    if (count >= MAX_PARALLEL_PROPOSALS_PER_INTENT) {
      continue;
    }
    counts.set(branch, count + 1);
    selected.push(draft);
  }
  return selected;
}

export function estimatePreviewCacheBytes(preview: ComparePreviewResult): number {
  return (preview.base.audio.length + preview.proposed.audio.length) * Float64Array.BYTES_PER_ELEMENT;
}

export function addPreviewToCacheBudget(
  current: Record<string, ComparePreviewResult>,
  draftId: string,
  preview: ComparePreviewResult,
): Record<string, ComparePreviewResult> {
  const entries = Object.entries({ ...current, [draftId]: preview });
  const retained: [string, ComparePreviewResult][] = [];
  let totalBytes = 0;
  for (const [id, cachedPreview] of entries.slice(-MAX_PREVIEW_CACHE_ENTRIES).reverse()) {
    const bytes = estimatePreviewCacheBytes(cachedPreview);
    if (retained.length < MAX_PREVIEW_CACHE_ENTRIES && totalBytes + bytes <= MAX_PREVIEW_CACHE_BYTES) {
      retained.push([id, cachedPreview]);
      totalBytes += bytes;
    }
  }
  return Object.fromEntries(retained.reverse());
}

export function PluginHealthIndicator({
  healthEntry,
}: {
  healthEntry?: PluginHealthView;
}) {
  const status = healthEntry?.status ?? "available";
  const isClamped = healthEntry?.latency_clamped ?? false;
  const rawLatency = healthEntry?.raw_latency ?? 0;

  return (
    <span className={`plugin-health ${status}${isClamped ? " clamped" : ""}`}>
      {pluginHealthLabel(status)} · {pluginHealthDetail(status)}
      {isClamped && ` (Warning: 報告 latency ${rawLatency} samples / 補償上限 4096 samples)`}
    </span>
  );
}

type TrackParamValue =
  | { type: "volume"; value: number }
  | { type: "pan"; value: number }
  | { type: "mute"; value: boolean }
  | { type: "solo"; value: boolean };

interface HttpGrant {
  id: string;
  label: string;
}

interface ApprovedHttpGrant {
  grant: HttpGrant;
  token: string;
}

export interface EffectParameterView {
  paramId: string;
  metadata: ParameterMetadata;
  value: number;
}

function makeSetTrackCommand(
  track: string,
  value: TrackParamValue,
): Batch {
  return {
    label: `Set track ${value.type}`,
    commands: [{ kind: "set_track_param", payload: { track, value } }],
  };
}

export function metadataForEffect(
  effect: TrackDetail["effects"][number],
  metadata: ParameterMetadata[],
): EffectParameterView[] {
  const byParam = new Map<string, ParameterMetadata>();
  for (const item of metadata) {
    const prefix = `${effect.id}:`;
    if (item.id.startsWith(prefix)) {
      byParam.set(item.id.slice(prefix.length), item);
    }
  }
  for (const [paramId, value] of Object.entries(effect.params)) {
    if (!byParam.has(paramId)) {
      byParam.set(paramId, {
        id: paramId,
        name: paramId,
        unit: "plain",
        minimum: Math.min(0, value),
        maximum: Math.max(1, value),
        description: "",
      });
    }
  }
  return Array.from(byParam.entries()).map(([paramId, item]) => ({
    paramId,
    metadata: item,
    value: effect.params[paramId] ?? item.minimum,
  }));
}

export function makeSetEffectParamCommand(
  effect: TrackDetail["effects"][number],
  paramId: string,
  value: number,
): Batch {
  return {
    label: `Set ${effect.plugin_id.id} ${paramId}`,
    commands: [
      {
        kind: "set_effect_param",
        payload: { instance: effect.id, param_id: paramId, value },
      },
    ],
  };
}

const PIANO_ROLL_TICK_STEP = 240_000;
const PIANO_ROLL_DEFAULT_LEN = 480_000;

export function makeAddNoteCommand(clipId: string, note: MidiNote): Batch {
  return {
    label: "Add MIDI note",
    commands: [{ kind: "add_notes", payload: { clip: clipId, notes: [note] } }],
  };
}

export function makeDeleteNoteCommand(clipId: string, note: MidiNote): Batch {
  return {
    label: "Delete MIDI note",
    commands: [{ kind: "delete_notes", payload: { clip: clipId, notes: [note] } }],
  };
}

export function makeMoveNoteCommand(clipId: string, note: MidiNote, start: number): Batch {
  return {
    label: "Move MIDI note",
    commands: [{ kind: "move_notes", payload: { clip: clipId, from: [note], start } }],
  };
}

export function makeResizeNoteCommand(clipId: string, note: MidiNote, len: number): Batch {
  return {
    label: "Resize MIDI note",
    commands: [{ kind: "resize_notes", payload: { clip: clipId, from: [note], len } }],
  };
}

export function makeSetNoteVelocityCommand(
  clipId: string,
  note: MidiNote,
  velocity: number,
): Batch {
  return {
    label: "Set MIDI velocity",
    commands: [
      { kind: "set_note_velocity", payload: { clip: clipId, from: [note], velocity } },
    ],
  };
}

function fadeMs(fade: Fade | null, sampleRate: number): number {
  if (!fade || fade.len.type !== "samples") {
    return 0;
  }
  return Math.round((fade.len.value / sampleRate) * 1000);
}

function makeFade(ms: number, curve: Fade["curve"], sampleRate: number): Fade | null {
  if (!Number.isFinite(ms) || ms <= 0) {
    return null;
  }
  return {
    len: { type: "samples", value: Math.round((ms / 1000) * sampleRate) },
    curve,
  };
}

interface ClipInspectorProps {
  clip: ClipDetail;
  trackName: string;
  sampleRate: number;
  busy: boolean;
  onApplyBatch: (batch: Batch) => void;
}

interface PianoRollProps {
  clip: ClipDetail;
  busy: boolean;
  onApplyBatch: (batch: Batch) => void;
}

function PianoRoll({ clip, busy, onApplyBatch }: PianoRollProps) {
  const content = clip.content.type === "midi" ? clip.content.value : null;
  const [selectedIndex, setSelectedIndex] = useState(0);
  if (!content) {
    return null;
  }
  const notes = content.notes;
  const selected = notes[selectedIndex] ?? notes[0] ?? null;
  const length = Math.max(
    content.local_len,
    ...notes.map((note) => note.start + note.len),
    PIANO_ROLL_DEFAULT_LEN * 4,
  );
  const addNote = () => {
    onApplyBatch(
      makeAddNoteCommand(clip.clip_id, {
        start: content.local_start,
        len: PIANO_ROLL_DEFAULT_LEN,
        key: 60,
        velocity: 96,
      }),
    );
  };

  return (
    <section className="piano-roll">
      <div className="section-heading">
        <div>
          <h2>Piano Roll</h2>
          <span>{notes.length} notes</span>
        </div>
        <button disabled={busy} onClick={addNote}>
          Add Note
        </button>
      </div>
      <div className="piano-grid" role="grid" aria-label="Piano roll notes">
        {Array.from({ length: 25 }, (_, row) => 72 - row).map((key) => (
          <div className="piano-key-row" key={key}>
            <span>{key}</span>
            <div>
              {notes
                .map((note, index) => ({ note, index }))
                .filter(({ note }) => note.key === key)
                .map(({ note, index }) => (
                  <button
                    key={`${note.start}-${note.len}-${note.key}-${note.velocity}-${index}`}
                    className={`midi-note ${index === selectedIndex ? "selected" : ""}`}
                    style={{
                      left: `${(note.start / length) * 100}%`,
                      width: `${Math.max((note.len / length) * 100, 1.5)}%`,
                    }}
                    disabled={busy}
                    onClick={() => setSelectedIndex(index)}
                    title={`key ${note.key} velocity ${note.velocity}`}
                  />
                ))}
            </div>
          </div>
        ))}
      </div>
      <div className="piano-controls">
        <button
          disabled={busy || !selected}
          onClick={() =>
            selected &&
            onApplyBatch(
              makeMoveNoteCommand(
                clip.clip_id,
                selected,
                Math.max(0, selected.start - PIANO_ROLL_TICK_STEP),
              ),
            )
          }
        >
          Left
        </button>
        <button
          disabled={busy || !selected}
          onClick={() =>
            selected &&
            onApplyBatch(
              makeMoveNoteCommand(clip.clip_id, selected, selected.start + PIANO_ROLL_TICK_STEP),
            )
          }
        >
          Right
        </button>
        <button
          disabled={busy || !selected}
          onClick={() =>
            selected &&
            onApplyBatch(
              makeResizeNoteCommand(
                clip.clip_id,
                selected,
                Math.max(PIANO_ROLL_TICK_STEP, selected.len - PIANO_ROLL_TICK_STEP),
              ),
            )
          }
        >
          Shorter
        </button>
        <button
          disabled={busy || !selected}
          onClick={() =>
            selected &&
            onApplyBatch(
              makeResizeNoteCommand(clip.clip_id, selected, selected.len + PIANO_ROLL_TICK_STEP),
            )
          }
        >
          Longer
        </button>
        <label>
          <span>Velocity</span>
          <input
            type="range"
            min="1"
            max="127"
            step="1"
            disabled={busy || !selected}
            value={selected?.velocity ?? 1}
            onChange={(event) =>
              selected &&
              onApplyBatch(
                makeSetNoteVelocityCommand(clip.clip_id, selected, Number(event.target.value)),
              )
            }
          />
        </label>
        <button
          className="danger"
          disabled={busy || !selected}
          onClick={() => selected && onApplyBatch(makeDeleteNoteCommand(clip.clip_id, selected))}
        >
          Delete
        </button>
      </div>
    </section>
  );
}

function ClipInspector({
  clip,
  trackName,
  sampleRate,
  busy,
  onApplyBatch,
}: ClipInspectorProps) {
  const [gain, setGain] = useState(clip.gain_db);
  const [fadeInMs, setFadeInMs] = useState(() => fadeMs(clip.fades.fade_in, sampleRate));
  const [fadeOutMs, setFadeOutMs] = useState(() => fadeMs(clip.fades.fade_out, sampleRate));
  const [fadeInCurve, setFadeInCurve] = useState<Fade["curve"]>(
    clip.fades.fade_in?.curve ?? "linear",
  );
  const [fadeOutCurve, setFadeOutCurve] = useState<Fade["curve"]>(
    clip.fades.fade_out?.curve ?? "equal_power",
  );

  const commitGain = () => {
    if (gain !== clip.gain_db) {
      onApplyBatch({
        label: "Set clip gain",
        commands: [
          { kind: "set_clip_gain", payload: { clip: clip.clip_id, gain } },
        ],
      });
    }
  };
  const commitFade = (edge: "start" | "end") => {
    const ms = edge === "start" ? fadeInMs : fadeOutMs;
    const curve = edge === "start" ? fadeInCurve : fadeOutCurve;
    onApplyBatch({
      label: edge === "start" ? "Set fade in" : "Set fade out",
      commands: [
        {
          kind: "set_fade",
          payload: {
            clip: clip.clip_id,
            edge,
            fade: makeFade(ms, curve, sampleRate),
          },
        },
      ],
    });
  };

  return (
    <section className="clip-inspector">
      <div className="section-heading">
        <div>
          <h2>Clip</h2>
          <span>
            {trackName} · {clip.clip_id.slice(0, 8)}
          </span>
        </div>
      </div>
      <div className="mix-grid">
        <label>
          <span>Clip gain {gain.toFixed(1)} dB</span>
          <input
            type="range"
            min="-60"
            max="12"
            step="0.5"
            value={gain}
            disabled={busy}
            onChange={(event) => setGain(Number(event.target.value))}
            onPointerUp={commitGain}
            onBlur={commitGain}
          />
        </label>
        <label>
          <span>Fade in (ms)</span>
          <input
            type="number"
            min="0"
            step="10"
            value={fadeInMs}
            disabled={busy}
            onChange={(event) => setFadeInMs(Number(event.target.value))}
            onBlur={() => commitFade("start")}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                commitFade("start");
              }
            }}
          />
        </label>
        <label>
          <span>Curve</span>
          <select
            value={fadeInCurve}
            disabled={busy}
            onChange={(event) => {
              setFadeInCurve(event.target.value as Fade["curve"]);
            }}
            onBlur={() => commitFade("start")}
          >
            <option value="linear">Linear</option>
            <option value="equal_power">Equal power</option>
          </select>
        </label>
        <label>
          <span>Fade out (ms)</span>
          <input
            type="number"
            min="0"
            step="10"
            value={fadeOutMs}
            disabled={busy}
            onChange={(event) => setFadeOutMs(Number(event.target.value))}
            onBlur={() => commitFade("end")}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                commitFade("end");
              }
            }}
          />
        </label>
        <label>
          <span>Curve</span>
          <select
            value={fadeOutCurve}
            disabled={busy}
            onChange={(event) => {
              setFadeOutCurve(event.target.value as Fade["curve"]);
            }}
            onBlur={() => commitFade("end")}
          >
            <option value="linear">Linear</option>
            <option value="equal_power">Equal power</option>
          </select>
        </label>
      </div>
    </section>
  );
}

interface MediaIssuesProps {
  issues: MediaIssue[];
  busy: boolean;
  onRelink: (mediaId: string) => void;
  onContinueWithProxy: (mediaId: string) => void;
}

function MediaIssuesBanner({
  issues,
  busy,
  onRelink,
  onContinueWithProxy,
}: MediaIssuesProps) {
  if (issues.length === 0) {
    return null;
  }
  return (
    <div className="notice media-issues">
      <strong>Missing media files</strong>
      {issues.map((issue) => (
        <div className="media-issue-row" key={issue.media_id}>
          <span>
            {issue.original_missing ? "Original missing" : "Proxy missing"} ·{" "}
            {issue.original_ref ?? issue.proxy_ref} ({issue.storage_mode})
          </span>
          {issue.original_missing && (
            <>
              <button disabled={busy} onClick={() => onRelink(issue.media_id)}>
                Relink…
              </button>
              <button
                disabled={busy}
                className="secondary"
                onClick={() => onContinueWithProxy(issue.media_id)}
              >
                Continue with proxy
              </button>
            </>
          )}
        </div>
      ))}
    </div>
  );
}

export default function App() {
  const [ui, dispatch] = useReducer(reduceUiState, initialUiState);
  const [mixDraft, setMixDraft] = useState<Record<string, { gain: number; pan: number }>>({});
  const [selectedClipId, setSelectedClipId] = useState<string | null>(null);
  const [snapMusical, setSnapMusical] = useState(false);
  const [previews, setPreviews] = useState<Record<string, ComparePreviewResult>>({});
  const [httpGrants, setHttpGrants] = useState<HttpGrant[]>([]);
  const [newHttpToken, setNewHttpToken] = useState<string | null>(null);
  const [semanticSummary, setSemanticSummary] = useState<DesktopSemanticSummary | null>(null);
  const [parameterMetadata, setParameterMetadata] = useState<ParameterMetadata[]>([]);
  const [effectParamDraft, setEffectParamDraft] = useState<Record<string, number>>({});
  const [refineFeedback, setRefineFeedback] = useState<Record<string, string>>({});
  const [refineRouting, setRefineRouting] = useState<Record<string, "replace" | "extend" | "adjust">>({});
  const [contextTab, setContextTab] = useState<"partner" | "inspector" | "history" | "analysis">("inspector");
  const [layoutProfile, setLayoutProfile] = useState<"compose" | "mix" | "partner">("compose");
  const [browserOpen, setBrowserOpen] = useState(true);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [paletteQuery, setPaletteQuery] = useState("");

  const refreshHttpGrants = useCallback(async () => {
    setHttpGrants(await invoke<HttpGrant[]>("list_http_grants"));
  }, []);

  const refresh = useCallback(async () => {
    const [project, drafts, semantic, parameters] = await Promise.all([
      invoke<DesktopState>("query_state"),
      invoke<Draft[]>("list_drafts"),
      invoke<DesktopSemanticSummary>("semantic_summary").catch(() => null),
      invoke<ParameterMetadata[]>("get_parameter_metadata").catch(() => []),
    ]);
    dispatch({ type: "loaded", project, drafts });
    setSemanticSummary(semantic);
    setParameterMetadata(parameters);
  }, []);

  const run = useCallback(
    async (operation: () => Promise<unknown>, shouldRefresh = true) => {
      dispatch({ type: "busy", busy: true });
      dispatch({ type: "error", error: null });
      try {
        await operation();
        if (shouldRefresh) {
          await refresh();
        }
      } catch (error) {
        dispatch({ type: "error", error: errorMessage(error) });
      } finally {
        dispatch({ type: "busy", busy: false });
      }
    },
    [refresh],
  );

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void (async () => {
      await invoke("wait_until_ready");
      await refresh();
      await refreshHttpGrants();
      unlisten = await listen<DesktopEvent>("float://event", (message) => {
        dispatch({ type: "event", event: message.payload });
        if (
          message.payload.type === "revision" ||
          message.payload.type === "drafts_changed"
        ) {
          void refresh();
        }
      });
      await invoke("subscribe_events");
    })().catch((error) => {
      dispatch({ type: "error", error: errorMessage(error) });
    });
    return () => unlisten?.();
  }, [refresh, refreshHttpGrants]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setPaletteOpen((open) => !open);
        return;
      }
      if (event.key === "Escape") {
        setPaletteOpen(false);
      }
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
        event.preventDefault();
        void run(() => invoke("save_project"), false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [run]);

  const transport = ui.transport ?? ui.project?.transport;
  const tracks = ui.project?.tracks ?? [];
  const history = ui.project?.history ?? [];
  const backend = ui.backend ?? ui.project?.backend;
  const pendingDrafts = ui.drafts.filter((draft) => draft.status === "pending");
  const visiblePendingDrafts = useMemo(
    () => selectParallelProposalDrafts(pendingDrafts),
    [pendingDrafts],
  );
  const inactiveDrafts = ui.drafts.filter((draft) => draft.status !== "pending");

  const playPreview = useCallback(
    async (preview: PreviewResult) => {
      const context = new AudioContext({ sampleRate: ui.project?.sample_rate });
      const frames = Math.floor(preview.audio.length / 2);
      const buffer = context.createBuffer(2, frames, ui.project?.sample_rate ?? 48_000);
      const left = buffer.getChannelData(0);
      const right = buffer.getChannelData(1);
      for (let frame = 0; frame < frames; frame += 1) {
        left[frame] = preview.audio[frame * 2] ?? 0;
        right[frame] = preview.audio[frame * 2 + 1] ?? 0;
      }
      const source = context.createBufferSource();
      source.buffer = buffer;
      source.connect(context.destination);
      source.addEventListener("ended", () => void context.close());
      source.start();
    },
    [ui.project?.sample_rate],
  );

  const pendingMix = useMemo(() => {
    const values: Record<string, { gain: number; pan: number }> = {};
    for (const track of tracks) {
      values[track.track_id] = mixDraft[track.track_id] ?? {
        gain: track.gain_db,
        pan: track.pan,
      };
    }
    return values;
  }, [mixDraft, tracks]);

  const applyBatch = (batch: Batch) =>
    run(() => invoke("apply_batch", { batch }));

  const selectedClip = useMemo(() => {
    for (const track of tracks) {
      const clip = track.clips.find((candidate) => candidate.clip_id === selectedClipId);
      if (clip) {
        return { track, clip };
      }
    }
    return null;
  }, [tracks, selectedClipId]);

  const commitMix = (track: TrackDetail, type: "volume" | "pan") => {
    const pending = pendingMix[track.track_id];
    const value = type === "volume" ? pending.gain : pending.pan;
    void applyBatch(
      makeSetTrackCommand(track.track_id, { type, value } as
        | { type: "volume"; value: number }
        | { type: "pan"; value: number }),
    );
  };

  const commitEffectParam = (
    effect: TrackDetail["effects"][number],
    paramId: string,
    value: number,
  ) => {
    void applyBatch(makeSetEffectParamCommand(effect, paramId, value));
  };

  if (!ui.project) {
    return (
      <main className="loading">
        <h1>Float DAW</h1>
        <p>{ui.error ?? "Opening project…"}</p>
      </main>
    );
  }

  return (
    <main className={`app-shell profile-${layoutProfile}${browserOpen ? " browser-open" : " browser-closed"}`}>
      <aside className="browser-pane" aria-label="Browser">
        <div className="pane-title">
          <div><span className="eyebrow">LIBRARY</span><h2>Browser</h2></div>
          <button className="icon-button" onClick={() => setBrowserOpen(false)} aria-label="Close browser">×</button>
        </div>
        <label className="search-field">
          <span aria-hidden="true">⌕</span>
          <input placeholder="Search files, plugins, presets" />
          <kbd>⌘F</kbd>
        </label>
        <nav className="browser-tabs" aria-label="Browser categories">
          <button className="active">Project</button><button>Plugins</button><button>Presets</button>
        </nav>
        <div className="browser-tree">
          <p className="tree-label">PROJECT TRACKS</p>
          {tracks.map((track, index) => (
            <button className="tree-item" key={track.track_id} onClick={() => setContextTab("inspector")}>
              <i style={{ background: `hsl(${184 + index * 38} 54% 56%)` }} />
              <span><strong>{track.name}</strong><small>{track.kind} · {track.clips.length} clips</small></span>
              <b>{track.effects.length}</b>
            </button>
          ))}
          <p className="tree-label">QUICK ACCESS</p>
          <button className="tree-item"><span><strong>Recent media</strong><small>Imported audio</small></span></button>
          <button className="tree-item"><span><strong>Favorites</strong><small>Plugins & presets</small></span></button>
        </div>
        <button className="import-drop" disabled={ui.busy} onClick={() => void run(() => invoke("import_media"))}>
          <span>＋</span><strong>Import audio</strong><small>WAV files</small>
        </button>
      </aside>
      <section className="editor-pane">
        <header className="topbar">
          <div>
            <div className="brand-row"><button className="icon-button browser-trigger" onClick={() => setBrowserOpen(true)}>☰</button><span className="app-mark">F</span><h1>Float</h1><span className="project-state">● Saved</span></div>
            <p title={ui.project.project_path}>{ui.project.project_path}</p>
          </div>
          <div className="topbar-actions">
            <div className="profile-switch" aria-label="Layout profile">
              {(["compose", "mix", "partner"] as const).map((profile) => <button key={profile} className={layoutProfile === profile ? "active" : ""} onClick={() => setLayoutProfile(profile)}>{profile}</button>)}
            </div>
            <span className={`backend backend-${backend?.state}`}>
              {backend?.state ?? "unknown"}
            </span>
            <button
              disabled={ui.busy}
              onClick={() => void run(() => invoke("import_media"))}
            >
              Import WAV
            </button>
            <button
              disabled={ui.busy}
              onClick={() => void run(() => invoke("save_project"), false)}
            >
              Save
            </button>
          </div>
        </header>

        {ui.project.load_notice && (
          <div className="notice">{ui.project.load_notice}</div>
        )}
        {ui.error && <div className="error">{ui.error}</div>}
        <MediaIssuesBanner
          issues={ui.project.media_issues ?? []}
          busy={ui.busy}
          onRelink={(mediaId) =>
            void run(() => invoke("relink_missing_media", { mediaId }))
          }
          onContinueWithProxy={(mediaId) =>
            void run(() =>
              invoke("resolve_missing_media", {
                mediaId,
                action: { action: "continue_with_proxy" },
              }),
            )
          }
        />

        <nav className="transport">
          <button
            className={transport?.playing ? "active" : ""}
            onClick={() =>
              void run(
                () =>
                  invoke("transport_control", {
                    action: { action: "play" },
                  }),
                false,
              )
            }
          >
            <span aria-hidden="true">▶</span><span className="sr-only">Play</span>
          </button>
          <button
            onClick={() =>
              void run(
                () =>
                  invoke("transport_control", {
                    action: { action: "stop" },
                  }),
                false,
              )
            }
          >
            <span aria-hidden="true">■</span><span className="sr-only">Stop</span>
          </button>
          <strong>{transport?.position_sample.toLocaleString() ?? 0} smp</strong>
          <span>
            {transport?.musical.bar ?? 1}.{transport?.musical.beat ?? 1}.
            {transport?.musical.tick ?? 0}
          </span>
          <label className="tempo-control">
            <input
              key={`tempo-${ui.project.tempo_bpm}`}
              type="number"
              min="20"
              max="400"
              step="0.1"
              defaultValue={ui.project.tempo_bpm}
              disabled={ui.busy}
              onKeyDown={(event) => {
                if (event.key !== "Enter") {
                  return;
                }
                const bpm = Number((event.target as HTMLInputElement).value);
                if (Number.isFinite(bpm) && bpm > 0 && bpm !== ui.project?.tempo_bpm) {
                  void applyBatch({
                    label: `Set tempo ${bpm} BPM`,
                    commands: [{ kind: "set_tempo", payload: { bpm, at: null } }],
                  });
                }
              }}
            />
            BPM
          </label>
          <span className="spacer" />
          <button
            disabled={!ui.project.can_undo || ui.busy}
            onClick={() => void run(() => invoke("undo"))}
          >
            Undo
          </button>
          <button
            disabled={!ui.project.can_redo || ui.busy}
            onClick={() => void run(() => invoke("redo"))}
          >
            Redo
          </button>
        </nav>

        <section className="intent-strip">
          <span className="intent-icon">◎</span>
          <div><span className="eyebrow">PROJECT INTENT</span><strong>Shape the sound with clarity while preserving its natural character</strong></div>
          <button className="scope-chip" onClick={() => setContextTab("partner")}>Scope · {selectedClip ? selectedClip.track.name : "Entire project"}</button>
          <span className="draft-count">◇ {pendingDrafts.length} draft{pendingDrafts.length === 1 ? "" : "s"}</span>
        </section>

        <section className="timeline-section">
          <div className="section-heading">
            <div>
              <h2>Arrangement</h2>
              <span>
                rev {ui.project.revision} · {ui.project.sample_rate.toLocaleString()} Hz
              </span>
            </div>
            <label className="snap-toggle">
              <input
                type="checkbox"
                checked={snapMusical}
                onChange={(e) => setSnapMusical(e.target.checked)}
              />
              Snap musical
            </label>
          </div>
          <div className="timeline-viewport">
            <Timeline
              tracks={tracks}
              sampleRate={ui.project.sample_rate}
              revision={ui.project.revision}
              playheadSample={transport?.position_sample ?? 0}
              selectedClipId={selectedClipId}
              snapMusical={snapMusical}
              onSelectClip={setSelectedClipId}
              onApplyBatch={(batch) => {
                // Delete clip goes through confirm_destructive; others through apply_batch
                const hasDelete = batch.commands.some((c) => c.kind === "delete_clip");
                if (hasDelete) {
                  void run(() => invoke("confirm_destructive", { batch }));
                } else {
                  void applyBatch(batch);
                }
              }}
            />
          </div>
        </section>

        {selectedClip && (
          <ClipInspector
            key={`${selectedClip.clip.clip_id}-${ui.project.revision}`}
            clip={selectedClip.clip}
            trackName={selectedClip.track.name}
            sampleRate={ui.project.sample_rate}
            busy={ui.busy}
            onApplyBatch={(batch) => void applyBatch(batch)}
          />
        )}

        {selectedClip?.clip.content.type === "midi" && (
          <PianoRoll
            key={`piano-${selectedClip.clip.clip_id}-${ui.project.revision}`}
            clip={selectedClip.clip}
            busy={ui.busy}
            onApplyBatch={(batch) => void applyBatch(batch)}
          />
        )}

        <section className="detail-deck" aria-label="Device chain">
          <nav className="deck-tabs">
            <button>Detail Deck</button>
            <button className="active">Device Chain</button>
            <button>Piano Roll</button>
            <button>Audio Editor</button>
            <button>Automation</button>
            <button>Mixer</button>
            <span className="spacer" />
            <span>View: ▦</span>
          </nav>
          <div className="device-rack">
            <article className="meter-device compact"><strong>Input</strong><div className="meter-bars"><i /><i /></div><small>0.0 dB</small></article>
            <article className="rack-device eq-device"><strong><i /> EQ</strong><div className="eq-graph"><span className="eq-line" /><b>●</b><b>●</b><b>●</b></div><div className="knob-row"><span>◔<small>Low</small></span><span>◔<small>Mid</small></span><span>◔<small>High</small></span></div></article>
            <article className="rack-device"><strong><i /> Compressor</strong><div className="compressor-graph"><span /></div><div className="device-values"><span>Thresh<br/><b>-21.0 dB</b></span><span>Ratio<br/><b>3.5 : 1</b></span><span>Mix<br/><b>100%</b></span></div></article>
            <article className="rack-device narrow"><strong><i /> Saturation</strong><div className="big-knob">◔</div><span className="value-label">Drive&nbsp; 18%</span><div className="big-knob small">◔</div><span className="value-label">Tone&nbsp; 0.00</span></article>
            <article className="rack-device draft-device"><span className="device-badge">Draft</span><strong><i /> De-esser</strong><div className="wave-preview">⌁⌁⌁⌁⌁</div><small>Vocal control</small></article>
            <article className="rack-device"><strong><i /> Reverb</strong><div className="reverb-preview"/><div className="knob-row two"><span>◔<small>Decay<br/>1.8 s</small></span><span>◔<small>Mix</small></span></div></article>
            <article className="meter-device compact"><strong>Output</strong><div className="meter-bars"><i /><i /></div><small>0.0 dB</small></article>
          </div>
        </section>

        <section className="tracks">
          <div className="section-heading">
            <div>
              <h2>Tracks</h2>
            </div>
            <button
              onClick={() => {
                const id = crypto.randomUUID();
                void applyBatch({
                  label: "Add audio track",
                  commands: [
                    {
                      kind: "add_track",
                      payload: {
                        id,
                        kind: "audio",
                        name: `Audio ${tracks.length + 1}`,
                      },
                    },
                  ],
                });
              }}
            >
              Add Track
            </button>
            <button
              onClick={() => {
                const track = crypto.randomUUID();
                const clip = crypto.randomUUID();
                void applyBatch({
                  label: "Add MIDI track",
                  commands: [
                    {
                      kind: "add_track",
                      payload: {
                        id: track,
                        kind: "midi",
                        name: `MIDI ${tracks.length + 1}`,
                      },
                    },
                    {
                      kind: "add_clip",
                      payload: {
                        track,
                        clip,
                        placement: { type: "musical", start: 0 },
                        extent: { type: "musical", len: PIANO_ROLL_DEFAULT_LEN * 4 },
                        content: {
                          type: "midi",
                          value: {
                            notes: [],
                            local_start: 0,
                            local_len: PIANO_ROLL_DEFAULT_LEN * 4,
                          },
                        },
                      },
                    },
                  ],
                });
              }}
            >
              Add MIDI
            </button>
          </div>

          {tracks.length === 0 ? (
            <div className="empty-state">
              Import a WAV or add a track to start the project.
            </div>
          ) : (
            tracks.map((track) => (
              <article className="track-card" key={track.track_id}>
                <div className="track-title">
                  <div>
                    <strong>{track.name}</strong>
                    <span>
                      {track.kind} · {track.clips.length} clip
                      {track.clips.length === 1 ? "" : "s"}
                    </span>
                  </div>
                  <button
                    className="danger"
                    onClick={() =>
                      void run(() =>
                        invoke("confirm_destructive", {
                          batch: {
                            label: `Delete ${track.name}`,
                            commands: [
                              {
                                kind: "delete_track",
                                payload: { track: track.track_id },
                              },
                            ],
                          },
                        }),
                      )
                    }
                  >
                    Delete
                  </button>
                </div>
                <div className="mix-grid">
                  <label>
                    <span>Gain {pendingMix[track.track_id]?.gain.toFixed(1)} dB</span>
                    <input
                      type="range"
                      min="-60"
                      max="12"
                      step="0.5"
                      value={pendingMix[track.track_id]?.gain ?? track.gain_db}
                      onChange={(event) =>
                        setMixDraft((current) => ({
                          ...current,
                          [track.track_id]: {
                            gain: Number(event.target.value),
                            pan: pendingMix[track.track_id]?.pan ?? track.pan,
                          },
                        }))
                      }
                      onPointerUp={() => commitMix(track, "volume")}
                      onBlur={() => commitMix(track, "volume")}
                    />
                  </label>
                  <label>
                    <span>Pan {pendingMix[track.track_id]?.pan.toFixed(2)}</span>
                    <input
                      type="range"
                      min="-1"
                      max="1"
                      step="0.05"
                      value={pendingMix[track.track_id]?.pan ?? track.pan}
                      onChange={(event) =>
                        setMixDraft((current) => ({
                          ...current,
                          [track.track_id]: {
                            gain: pendingMix[track.track_id]?.gain ?? track.gain_db,
                            pan: Number(event.target.value),
                          },
                        }))
                      }
                      onPointerUp={() => commitMix(track, "pan")}
                      onBlur={() => commitMix(track, "pan")}
                    />
                  </label>
                  <button
                    className={track.mute ? "active" : ""}
                    onClick={() =>
                      void applyBatch(
                        makeSetTrackCommand(track.track_id, {
                          type: "mute",
                          value: !track.mute,
                        }),
                      )
                    }
                  >
                    Mute
                  </button>
                  <button
                    className={track.solo ? "active" : ""}
                    onClick={() =>
                      void applyBatch(
                        makeSetTrackCommand(track.track_id, {
                          type: "solo",
                          value: !track.solo,
                        }),
                      )
                    }
                  >
                    Solo
                  </button>
                </div>
                <div className="automation-lanes">
                  <div className="lane-heading">
                    <strong>Effects & Automation</strong>
                    <span>processing integration pending</span>
                  </div>
                  {track.effects.map((effect) => {
                    const healthEntry =
                      track.plugin_health.find((entry) => entry.instance_id === effect.id);
                    const healthStatus = healthEntry?.status ?? "available";
                    const parameters = metadataForEffect(effect, parameterMetadata);
                    return (
                      <div className="automation-lane" key={effect.id}>
                        <div className="effect-header">
                          <span>
                            {effect.plugin_id.backend} · {effect.plugin_id.id}
                          </span>
                          <PluginHealthIndicator healthEntry={healthEntry} />
                          <button
                            className={effect.enabled ? "active" : "secondary"}
                            disabled={ui.busy}
                            onClick={() =>
                              void applyBatch({
                                label: `${effect.enabled ? "Bypass" : "Enable"} ${effect.plugin_id.id}`,
                                commands: [
                                  {
                                    kind: "set_effect_enabled",
                                    payload: {
                                      instance: effect.id,
                                      enabled: !effect.enabled,
                                    },
                                  },
                                ],
                              })
                            }
                          >
                            {effect.enabled ? "Enabled" : "Bypassed"}
                          </button>
                          {canRetryPlugin(healthStatus) && (
                            <button
                              className="secondary retry-plugin"
                              disabled={ui.busy}
                              onClick={() =>
                                void run(() => invoke("reinstantiate_plugins"))
                              }
                            >
                              Retry
                            </button>
                          )}
                        </div>
                        {effect.state_ref && (
                          <code className="preset-ref">
                            preset {effect.state_ref.hash.slice(0, 16)}
                          </code>
                        )}
                        {parameters.length === 0 ? (
                          <span className="muted">No editable parameters reported</span>
                        ) : (
                          <div className="effect-param-grid">
                            {parameters.map(({ paramId, metadata: param, value }) => {
                              const draftKey = `${effect.id}:${paramId}`;
                              const currentValue = effectParamDraft[draftKey] ?? value;
                              const step =
                                param.maximum - param.minimum <= 2 ? 0.001 : 0.01;
                              return (
                                <label className="effect-param" key={draftKey}>
                                  <span>
                                    {param.name} {currentValue.toFixed(3)}
                                    {param.unit && ` ${param.unit}`}
                                  </span>
                                  <input
                                    type="range"
                                    min={param.minimum}
                                    max={param.maximum}
                                    step={step}
                                    value={currentValue}
                                    disabled={ui.busy || !effect.enabled}
                                    onChange={(event) =>
                                      setEffectParamDraft((current) => ({
                                        ...current,
                                        [draftKey]: Number(event.target.value),
                                      }))
                                    }
                                    onPointerUp={() =>
                                      commitEffectParam(effect, paramId, currentValue)
                                    }
                                    onBlur={() =>
                                      commitEffectParam(effect, paramId, currentValue)
                                    }
                                  />
                                  <input
                                    type="number"
                                    min={param.minimum}
                                    max={param.maximum}
                                    step={step}
                                    value={currentValue}
                                    disabled={ui.busy || !effect.enabled}
                                    onChange={(event) =>
                                      setEffectParamDraft((current) => ({
                                        ...current,
                                        [draftKey]: Number(event.target.value),
                                      }))
                                    }
                                    onKeyDown={(event) => {
                                      if (event.key === "Enter") {
                                        commitEffectParam(
                                          effect,
                                          paramId,
                                          Number((event.target as HTMLInputElement).value),
                                        );
                                      }
                                    }}
                                    onBlur={(event) =>
                                      commitEffectParam(
                                        effect,
                                        paramId,
                                        Number(event.target.value),
                                      )
                                    }
                                  />
                                </label>
                              );
                            })}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              </article>
            ))
          )}
        </section>
      </section>

      <aside className="ai-pane" aria-label="Context dock">
        <div className="context-header">
          <div><span className="eyebrow">CONTEXT</span><h2>{contextTab[0].toUpperCase() + contextTab.slice(1)}</h2></div>
          <span className="partner-mode">Local · Suggest</span>
        </div>
        <nav className="context-tabs">
          {(["inspector", "partner", "history", "analysis"] as const).map((tab) => <button key={tab} className={contextTab === tab ? "active" : ""} onClick={() => setContextTab(tab)}>{tab}</button>)}
        </nav>
        {contextTab === "analysis" && <section>
          <div className="semantic-panel">
            <div className="section-heading">
              <div>
                <h2>Semantic</h2>
                <span>{semanticSummary?.semantic_available ? "available" : "unavailable"}</span>
              </div>
            </div>
            <div className="semantic-row">
              <strong>Similar</strong>
              <span>{semanticSummary?.similarity.matches.length ?? 0} matches</span>
            </div>
            <div className="semantic-row">
              <strong>Proposal spacing</strong>
              <span>
                {semanticSummary?.diversification.proposals
                  .map((proposal) =>
                    proposal.nearest_distance === null
                      ? "n/a"
                      : proposal.nearest_distance.toFixed(3),
                  )
                  .join(" · ") || "n/a"}
              </span>
            </div>
          </div>
        </section>}

        {contextTab === "partner" && <section>
          <div className="section-heading">
            <div>
              <h2>AI Proposals</h2>
              <span>{pendingDrafts.length} pending</span>
            </div>
          </div>
          <div className="proposal-list">
            {pendingDrafts.length === 0 ? (
              <p className="muted">MCP proposals appear here immediately.</p>
            ) : (
              visiblePendingDrafts.map((draft) => (
                <article
                  className="proposal-card"
                  key={draft.draft_id}
                  data-proposal-branch={proposalBranchKey(draft)}
                >
                  <div className="proposal-meta">
                    <span>AI · {draft.session_id.slice(0, 8)}</span>
                    {draft.destructive && <b>destructive</b>}
                  </div>
                  <h3>{draft.label}</h3>
                  {draft.semantic_distance && (
                    <div className="semantic-chip">
                      Semantic spacing{" "}
                      {draft.semantic_distance.nearest_distance === null
                        ? "n/a"
                        : draft.semantic_distance.nearest_distance.toFixed(3)}
                    </div>
                  )}
                  <ul>
                    {draft.diff.changes.map((change, index) => (
                      <li key={`${draft.draft_id}-${index}`}>{diffLine(change)}</li>
                    ))}
                  </ul>
                  {previews[draft.draft_id] && (
                    <div className="preview-summary">
                      <strong>
                        Fidelity: {previews[draft.draft_id].fidelity.status}
                      </strong>
                      {previews[draft.draft_id].fidelity.status !== "full" && (
                        <p>このプレビューは完全な再現ではありません</p>
                      )}
                      <span>
                        Δ LUFS{" "}
                        {previews[draft.draft_id].delta.integrated_lufs?.toFixed(2) ?? "n/a"} ·
                        Δ Peak{" "}
                        {previews[draft.draft_id].delta.true_peak_dbtp?.toFixed(2) ?? "n/a"} dB
                      </span>
                    </div>
                  )}
                  {draft.analysis_before && draft.analysis_after && (
                    <div className="analysis-diff" style={{ margin: "8px 0", fontSize: "0.9em" }}>
                      <strong style={{ display: "block", marginBottom: "4px" }}>実測差分 (Analysis Comparison)</strong>
                        <table className="analysis-table">
                        <thead>
                          <tr style={{ borderBottom: "1px solid #ccc" }}>
                            <th style={{ textAlign: "left", padding: "4px" }}>指標</th>
                            <th style={{ textAlign: "right", padding: "4px" }}>現状 (Before)</th>
                            <th style={{ textAlign: "right", padding: "4px" }}>提案 (After)</th>
                            <th style={{ textAlign: "right", padding: "4px" }}>変化 (Delta)</th>
                          </tr>
                        </thead>
                        <tbody>
                          <tr style={{ borderBottom: "1px solid #eee" }}>
                            <td style={{ padding: "4px" }}>ラウドネス (LUFS)</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_before.loudness?.integrated_lufs?.toFixed(2) ?? "n/a"}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_after.loudness?.integrated_lufs?.toFixed(2) ?? "n/a"}</td>
                            <td style={{ textAlign: "right", padding: "4px", color: ((draft.analysis_after.loudness?.integrated_lufs ?? 0) - (draft.analysis_before.loudness?.integrated_lufs ?? 0)) >= 0 ? "green" : "red" }}>
                              {((draft.analysis_after.loudness?.integrated_lufs ?? 0) - (draft.analysis_before.loudness?.integrated_lufs ?? 0)).toFixed(2)}
                            </td>
                          </tr>
                          <tr style={{ borderBottom: "1px solid #eee" }}>
                            <td style={{ padding: "4px" }}>スペクトル重心 (Hz)</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_before.spectrum?.centroid_hz?.toFixed(1) ?? "n/a"}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>{draft.analysis_after.spectrum?.centroid_hz?.toFixed(1) ?? "n/a"}</td>
                            <td style={{ textAlign: "right", padding: "4px" }}>
                              {((draft.analysis_after.spectrum?.centroid_hz ?? 0) - (draft.analysis_before.spectrum?.centroid_hz ?? 0)).toFixed(1)}
                            </td>
                          </tr>
                        </tbody>
                      </table>
                    </div>
                  )}
                  {draft.parent && (
                    <div className="lineage-map" style={{ margin: "8px 0", padding: "6px", backgroundColor: "#f5f5f5", borderRadius: "4px", fontSize: "0.85em" }}>
                      <strong>系譜: </strong>
                      <span>元提案 ({draft.parent.slice(0, 8)})</span>
                      <span style={{ margin: "0 6px" }}>➔</span>
                      <span style={{ padding: "2px 6px", backgroundColor: "#e0e0e0", borderRadius: "3px", marginRight: "6px" }}>
                        {draft.routing === "replace" ? "置き換え" : draft.routing === "extend" ? "追加" : draft.routing === "adjust" ? "調整" : draft.routing}
                      </span>
                      <span style={{ margin: "0 6px" }}>➔</span>
                      <span style={{ fontWeight: "bold" }}>現在の提案</span>
                    </div>
                  )}
                  <div className="refine-form">
                    <strong style={{ display: "block", marginBottom: "4px" }}>この提案を精錬する (Refine)</strong>
                    <div style={{ display: "flex", gap: "8px" }}>
                      <select
                        value={refineRouting[draft.draft_id] ?? "adjust"}
                        onChange={(e) => setRefineRouting(prev => ({ ...prev, [draft.draft_id]: e.target.value as any }))}
                        style={{ padding: "4px", fontSize: "0.9em" }}
                      >
                        <option value="adjust">調整する</option>
                        <option value="extend">追加する</option>
                        <option value="replace">置き換える</option>
                      </select>
                      <input
                        type="text"
                        placeholder="日本語で指示を入力（例: 高域をもう少し控えめに）"
                        value={refineFeedback[draft.draft_id] ?? ""}
                        onChange={(e) => setRefineFeedback(prev => ({ ...prev, [draft.draft_id]: e.target.value }))}
                        style={{ flex: 1, padding: "4px", fontSize: "0.9em" }}
                      />
                      <button
                        onClick={() => {
                          const feedback = refineFeedback[draft.draft_id] || "精錬指示";
                          const routing = refineRouting[draft.draft_id] ?? "adjust";
                          void run(async () => {
                            await invoke("refine_draft", {
                              parentDraftId: draft.draft_id,
                              routing,
                              batchDelta: {
                                label: `Refine: ${feedback}`,
                                commands: []
                              },
                              rationaleRef: feedback
                            });
                            setRefineFeedback(prev => ({ ...prev, [draft.draft_id]: "" }));
                          });
                        }}
                        style={{ padding: "4px 12px", fontSize: "0.9em" }}
                      >
                        精錬実行
                      </button>
                    </div>
                  </div>
                  <div className="card-actions">
                    <button
                      className="secondary"
                      onClick={() =>
                        void run(async () => {
                          const result = await invoke<ComparePreviewResult>("compare_preview", {
                            draftId: draft.draft_id,
                            range: {
                              start_sample: 0,
                              end_sample: Math.max(1, (ui.project?.sample_rate ?? 48_000) * 10),
                            },
                          });
                          setPreviews((current) =>
                            addPreviewToCacheBudget(current, draft.draft_id, result),
                          );
                        }, false)
                      }
                    >
                      A/B Render
                    </button>
                    {previews[draft.draft_id] && (
                      <>
                        <button
                          className="secondary"
                          onClick={() => void playPreview(previews[draft.draft_id].base)}
                        >
                          A Current
                        </button>
                        <button
                          className="secondary"
                          onClick={() => void playPreview(previews[draft.draft_id].proposed)}
                        >
                          B Proposed
                        </button>
                      </>
                    )}
                    <button
                      onClick={() =>
                        void run(() =>
                          invoke("adopt_draft", { draftId: draft.draft_id }),
                        )
                      }
                    >
                      Adopt
                    </button>
                    <button
                      className="secondary"
                      onClick={() =>
                        void run(() =>
                          invoke("reject_draft", { draftId: draft.draft_id }),
                        )
                      }
                    >
                      Reject
                    </button>
                  </div>
                </article>
              ))
            )}
          </div>
          {inactiveDrafts.length > 0 && (
            <div className="inactive-drafts">
              <span>
                {inactiveDrafts.length} expired/rejected/adopted drafts retained for review
              </span>
              <button
                className="secondary"
                onClick={() => void run(() => invoke("clean_drafts"))}
              >
                Clean
              </button>
            </div>
          )}
        </section>}

        {contextTab === "inspector" && <section className="inspector-empty">
          <span className="inspector-glyph">◎</span>
          <h3>{selectedClip ? "Clip selected" : "Select something to inspect"}</h3>
          <p>{selectedClip ? `${selectedClip.track.name} · ${selectedClip.clip.clip_id.slice(0, 8)}` : "Choose a track, clip, or device to see its properties and draft differences."}</p>
          {selectedClip && <button onClick={() => setContextTab("partner")}>Ask Partner about selection</button>}
        </section>}

        {contextTab === "analysis" && <section className="http-grants">
          <div className="section-heading">
            <div>
              <h2>Local HTTP Access</h2>
              <span>{httpGrants.length} active grants</span>
            </div>
            <button
              onClick={() =>
                void run(async () => {
                  const approved = await invoke<ApprovedHttpGrant>("approve_http_grant", {
                    label: "Local MCP client",
                  });
                  setNewHttpToken(approved.token);
                  await refreshHttpGrants();
                }, false)
              }
            >
              Approve client
            </button>
          </div>
          {newHttpToken && (
            <div className="notice">
              <strong>New bearer token (shown once)</strong>
              <code>{newHttpToken}</code>
            </div>
          )}
          <div className="grant-list">
            {httpGrants.map((grant) => (
              <div key={grant.id}>
                <span>{grant.label}</span>
                <button
                  className="secondary"
                  onClick={() =>
                    void run(async () => {
                      await invoke("revoke_http_grant", { grantId: grant.id });
                      await refreshHttpGrants();
                    }, false)
                  }
                >
                  Revoke
                </button>
              </div>
            ))}
          </div>
        </section>}

        {contextTab === "history" && <section className="history-section">
          <div className="section-heading">
            <div>
              <h2>History</h2>
              <span>User and AI</span>
            </div>
          </div>
          <div className="history-list">
            {history.map((entry) => (
              <article key={entry.history_entry_id}>
                <div>
                  <strong>{entry.label}</strong>
                  <span>{actorLabel(entry.actor)}</span>
                </div>
                <small>
                  {entry.diff_summary.change_count} changes ·{" "}
                  {entry.diff_summary.operations.join(", ")}
                </small>
              </article>
            ))}
          </div>
        </section>}
      </aside>
      <footer className="status-bar">
        <span><i className="status-ok" /> Audio ready</span><span>{ui.project.sample_rate / 1000} kHz</span><span>Buffer stable</span>
        <span className="spacer" /><span>{tracks.length} tracks</span><span>{ui.project.media_issues?.length ? `${ui.project.media_issues.length} warnings` : "No warnings"}</span><button onClick={() => setPaletteOpen(true)}>⌘K Commands</button>
      </footer>
      {paletteOpen && <div className="palette-backdrop" onMouseDown={() => setPaletteOpen(false)}>
        <section className="command-palette" role="dialog" aria-modal="true" aria-label="Command palette" onMouseDown={(event) => event.stopPropagation()}>
          <label><span>⌕</span><input autoFocus value={paletteQuery} onChange={(event) => setPaletteQuery(event.target.value)} placeholder="Search commands or ask Partner…" /><kbd>ESC</kbd></label>
          <p className="tree-label">AVAILABLE COMMANDS</p>
          {["Import audio", "Add audio track", "Add MIDI track", "Save project", "Ask Partner about selected audio"].filter((item) => item.toLowerCase().includes(paletteQuery.toLowerCase())).map((item, index) => <button key={item}><span>{index < 4 ? "⌘" : "◇"}</span><strong>{item}</strong><small>{index < 4 ? "Command" : "Partner request"}</small></button>)}
        </section>
      </div>}
    </main>
  );
}
