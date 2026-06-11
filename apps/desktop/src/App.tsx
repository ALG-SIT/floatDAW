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
  DesktopEvent,
  DesktopState,
  DiffChange,
  Draft,
  TrackDetail,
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

type TrackParamValue =
  | { type: "volume"; value: number }
  | { type: "pan"; value: number }
  | { type: "mute"; value: boolean }
  | { type: "solo"; value: boolean };

function makeSetTrackCommand(
  track: string,
  value: TrackParamValue,
): Batch {
  return {
    label: `Set track ${value.type}`,
    commands: [{ kind: "set_track_param", payload: { track, value } }],
  };
}

export default function App() {
  const [ui, dispatch] = useReducer(reduceUiState, initialUiState);
  const [mixDraft, setMixDraft] = useState<Record<string, { gain: number; pan: number }>>({});
  const [selectedClipId, setSelectedClipId] = useState<string | null>(null);
  const [snapMusical, setSnapMusical] = useState(false);

  const refresh = useCallback(async () => {
    const [project, drafts] = await Promise.all([
      invoke<DesktopState>("query_state"),
      invoke<Draft[]>("list_drafts"),
    ]);
    dispatch({ type: "loaded", project, drafts });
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
      await refresh();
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
  }, [refresh]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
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

  const commitMix = (track: TrackDetail, type: "volume" | "pan") => {
    const pending = pendingMix[track.track_id];
    const value = type === "volume" ? pending.gain : pending.pan;
    void applyBatch(
      makeSetTrackCommand(track.track_id, { type, value } as
        | { type: "volume"; value: number }
        | { type: "pan"; value: number }),
    );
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
    <main className="app-shell">
      <section className="editor-pane">
        <header className="topbar">
          <div>
            <h1>Float DAW</h1>
            <p title={ui.project.project_path}>{ui.project.project_path}</p>
          </div>
          <div className="topbar-actions">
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
            Play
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
            Stop
          </button>
          <strong>{transport?.position_sample.toLocaleString() ?? 0} smp</strong>
          <span>
            {transport?.musical.bar ?? 1}.{transport?.musical.beat ?? 1}.
            {transport?.musical.tick ?? 0}
          </span>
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

        <section className="timeline-section">
          <div className="section-heading">
            <div>
              <h2>Timeline</h2>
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
          {tracks.length > 0 && (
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
          )}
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
              </article>
            ))
          )}
        </section>
      </section>

      <aside className="ai-pane">
        <section>
          <div className="section-heading">
            <div>
              <h2>AI Proposals</h2>
              <span>{ui.drafts.length} pending</span>
            </div>
          </div>
          <div className="proposal-list">
            {ui.drafts.length === 0 ? (
              <p className="muted">MCP proposals appear here immediately.</p>
            ) : (
              ui.drafts.map((draft) => (
                <article className="proposal-card" key={draft.draft_id}>
                  <div className="proposal-meta">
                    <span>AI · {draft.session_id.slice(0, 8)}</span>
                    {draft.destructive && <b>destructive</b>}
                  </div>
                  <h3>{draft.label}</h3>
                  <ul>
                    {draft.diff.changes.map((change, index) => (
                      <li key={`${draft.draft_id}-${index}`}>{diffLine(change)}</li>
                    ))}
                  </ul>
                  <div className="card-actions">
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
        </section>

        <section className="history-section">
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
        </section>
      </aside>
    </main>
  );
}
