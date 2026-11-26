import type { DesktopState, TrackDetail } from "../src/types";
import type { Page } from "@playwright/test";

/** Install a small, stateful implementation of the Tauri boundary before Vite
 * loads application modules. It intentionally models only test-owned backend
 * responses; production IPC and the native WDIO suite are unaffected. */
export async function installTauriFixture(page: Page, initial: Partial<DesktopState> = {}, options: { cancelHistoryUndoAt?: number; cancelHistoryRedoAt?: number } = {}): Promise<void> {
  await page.addInitScript(({ initial, options }) => {
    let historyUndoCalls = 0;
    let historyRedoCalls = 0;
    type Track = TrackDetail;

    const emptyProject = () => ({
      project_path: "/tmp/playwright.floatproj",
      load_notice: null,
      revision: 0,
      has_unsaved_changes: false,
      sample_rate: 48_000,
      tempo_bpm: 120,
      tempo_changes: [{ id: "tempo-0", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" }],
      tracks: [] as Track[],
      sends: [],
      markers: [],
      history: [],
      can_undo: false,
      can_redo: false,
      transport: {
        playing: false,
        position_sample: 0,
        musical: { bar: 1, beat: 1, tick: 0 },
        loop_enabled: false,
        loop_start: 0,
        loop_end: 0,
        metronome_enabled: false,
        metronome_volume: 0.7,
      },
      backend: {
        state: "ready",
        detail: "Playwright fixture",
        events: [],
        sr_mode: { is_resampled: false, device_sr: 48_000, project_sr: 48_000 },
      },
      media_issues: [],
      recording: {
        recording: false,
        armed_track: null,
        input_source: null,
        input_level: 0,
        received_note: null,
        preview_frames: 0,
        dropped_samples: 0,
        count_in_bars: 0,
      },
    });

    let project = { ...emptyProject(), ...initial };
    const redoHistory = initial.redo_history ?? [];
    project.redo_history = redoHistory;
    let redoTrack: Track | null = null;
    const clone = () => structuredClone(project);
    const callbacks = new Map<number, (message: unknown) => void>();
    const eventHandlers = new Map<string, Set<number>>();
    let callbackId = 0;

    const settings = {
      general: { language: "en", terminology_mode: "friendly" as const },
      audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 },
      library: { loop_folders: [] },
      ai: {
        provider: null,
        endpoint: null,
        model: null,
        timeout_seconds: null,
        jev_enabled: false,
        jev_endpoint: "https://api.typesafe.ai/v1/systemone",
        jev_model: "jev-latest",
      },
    };

    window.__TAURI_INTERNALS__ = {
      transformCallback(callback: (message: unknown) => void) {
        const id = ++callbackId;
        callbacks.set(id, callback);
        return id;
      },
      unregisterCallback(id: number) { callbacks.delete(id); },
      convertFileSrc(path: string) { return `asset://localhost/${path}`; },
      async invoke(command: string, args: Record<string, unknown> = {}) {
        if (command === "get_startup_state") return { phase: "ready", error: null };
        if (command === "query_state") return clone();
        if (command === "list_drafts" || command === "list_loop_library" || command === "list_http_grants") return [];
        if (command === "wait_until_ready" || command === "subscribe_events" || command === "append_ui_health") return null;
        if (command === "semantic_summary") return null;
        if (command === "get_parameter_metadata" || command === "get_plugin_bus_layouts" || command === "output_devices" || command === "recording_inputs") return [];
        if (command === "get_app_settings") return structuredClone(settings);
        if (command === "get_loop_library_index_status") return { indexing: false, total: 0, embedded: 0, last_error: null, retry_pending: false };
        if (command === "agent_call") {
          const method = args.method;
          if (method === "list_production_sessions" || method === "list_work_branches" || method === "list_production_skills") return [];
          if (method === "get_project_overview") return { revision: project.revision, sample_rate: project.sample_rate, length_samples: 0 };
          if (method === "get_project_state") return { revision: project.revision };
          if (method === "read_production_skill") return { summary: null, content: "" };
          return null;
        }
        if (command === "mcp_endpoint_info") return { url: null, executable_path: null, project_path: project.project_path };
        if (command === "plugin:event|listen") {
          const event = String(args.event ?? "");
          const handler = Number(args.handler);
          const handlers = eventHandlers.get(event) ?? new Set<number>();
          handlers.add(handler);
          eventHandlers.set(event, handlers);
          return handler;
        }
        if (command === "plugin:event|unlisten") {
          const event = String(args.event ?? "");
          eventHandlers.get(event)?.delete(Number(args.eventId));
          return null;
        }
        if (command === "test_emit_native_menu") {
          const event = "float://native-menu-action";
          for (const handler of eventHandlers.get(event) ?? []) {
            callbacks.get(handler)?.({ event, id: handler, payload: args.action });
          }
          return null;
        }
        if (command === "apply_batch") {
          const batch = args.batch as { commands?: Array<{ kind: string; payload: Record<string, unknown> }> };
          const add = batch.commands?.find((entry) => entry.kind === "add_track");
          if (add) {
            redoTrack = null;
            project.tracks.push({
              track_id: String(add.payload.id), kind: "audio", name: String(add.payload.name),
              gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [],
            });
            project.revision += 1;
            project.has_unsaved_changes = true;
            project.can_undo = true;
          }
          const insert = batch.commands?.find((entry) => entry.kind === "insert_effect");
          if (insert) {
            const track = project.tracks.find((track) => track.track_id === insert.payload.track);
            if (track) track.effects.push({ id: String(insert.payload.instance), stable_slot_id: String(insert.payload.instance),
              plugin_id: { backend: "built_in", id: "float.chorus" }, enabled: true, params: {}, state_ref: null, latency_samples: 0 });
            project.revision += 1;
          }
          return { revision: project.revision };
        }
        if (command === "undo" && initial.history?.length) {
          if (++historyUndoCalls === options.cancelHistoryUndoAt) return null;
          const group = project.history[0]?.undo_group?.id;
          let size = 1;
          if (group) while (project.history[size]?.undo_group?.id === group) size++;
          redoHistory.unshift(...project.history.splice(0, size).reverse());
          project.can_undo = project.history.length > 0;
          project.can_redo = true;
          return { revision: ++project.revision };
        }
        if (command === "undo") {
          redoTrack = project.tracks.pop() ?? null;
          project.revision += 1;
          project.can_undo = false;
          project.can_redo = true;
          return null;
        }
        if (command === "redo" && redoHistory.length > 0) {
          if (args.baseRevision !== undefined && args.baseRevision !== project.revision) throw new Error("Stale redo");
          if (++historyRedoCalls === options.cancelHistoryRedoAt) return null;
          const group = redoHistory[0].undo_group?.id;
          let size = 1;
          if (group) while (redoHistory[size]?.undo_group?.id === group) size++;
          project.history.unshift(...redoHistory.splice(0, size).reverse());
          project.can_redo = redoHistory.length > 0;
          project.can_undo = true;
          return { revision: ++project.revision };
        }
        if (command === "redo") {
          if (redoTrack) project.tracks.push(structuredClone(redoTrack));
          project.revision += 1;
          project.can_undo = true;
          project.can_redo = false;
          return null;
        }
        if (command === "save_project") { project.has_unsaved_changes = false; return null; }
        if (command === "pick_import_files") return [];
        if (command === "inspect_import_files") {
          // Classifies by extension only; no fixture file declares a tempo.
          return ((args.paths as string[] | undefined) ?? []).map((path) => {
            const extension = path.split(".").pop()?.toLowerCase() ?? "";
            const kind = ["mid", "midi"].includes(extension) ? "midi" : ["wav", "aif", "aiff", "flac", "mp3", "m4a"].includes(extension) ? "audio" : "unsupported";
            return { path, file_name: path.split("/").pop() ?? path, kind, tempo: null,
              midi_parts: kind === "midi" ? [{ name: "MIDI", note_count: 1, percussion: false }] : [], error: null };
          });
        }
        return null;
      },
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  }, { initial, options });
}
