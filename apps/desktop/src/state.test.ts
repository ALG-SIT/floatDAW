import { describe, expect, it } from "vitest";
import { initialUiState, reduceUiState } from "./state";
import type { DesktopState, Draft } from "./types";

describe("reduceUiState", () => {
  it("applies draft and transport events without replacing project state", () => {
    const withDraft = reduceUiState(initialUiState, {
      type: "event",
      event: {
        type: "drafts_changed",
        drafts: [
          {
            draft_id: "draft",
            session_id: "session",
            label: "Add track",
            base_revision: 0,
      destructive: false,
      created_at_ms: 0,
      expires_at_ms: 1,
      status: "pending",
            execution_status: "preview_available",
            plan: [],
            scope_summary: "project",
            strength: 1,
            diff: {
              changes: [],
              impact: { affected_entities: 1, destructive_effects: 0 },
            },
          },
        ],
      },
    });
    const withTransport = reduceUiState(withDraft, {
      type: "event",
      event: {
        type: "transport",
        transport: {
          playing: true,
          position_sample: 48000,
          musical: { bar: 1, beat: 3, tick: 0 },
          loop_enabled: false,
          loop_start: 0,
          loop_end: 0,
          metronome_enabled: false,
          metronome_volume: 1.0,
        },
      },
    });

    expect(withTransport.drafts).toHaveLength(1);
    expect(withTransport.transport?.playing).toBe(true);
    expect(withTransport.project).toBeNull();
  });

  it("applies a transport command acknowledgement without reloading project state", () => {
    const transport = { playing: false, position_sample: 12, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 1.0 };
    const state = { project: null, drafts: [], transport, backend: null, busy: false, error: null };
    const next = reduceUiState(state, { type: "transport_ack", playing: true, positionSample: 12 });
    expect(next.transport?.playing).toBe(true);
    expect(next.busy).toBe(false);
  });

  it("handles plugin_state_capture_active in transport events and treats missing as false without setting global busy", () => {
    const mockProject = {
      project_id: "p1",
      revision: 10,
      transport: {
        playing: false,
        position_sample: 0,
        musical: { bar: 1, beat: 1, tick: 0 },
        loop_enabled: false,
        loop_start: 0,
        loop_end: 0,
        metronome_enabled: false,
        metronome_volume: 1.0,
      },
      tracks: [],
      history: [],
      prior_history: [],
      backend: null,
      recording: {
        recording: false,
        armed_track: null,
        input_source: null,
        input_level: 0,
        received_note: null,
        preview_frames: 0,
        monitor_dropped_events: 0,
        monitor_forward_failures: 0,
        dropped_samples: 0,
        count_in_bars: 0,
      },
      sample_rate: 48000,
      tempo_bpm: 120,
      time_signature: { numerator: 4, denominator: 4 },
      has_unsaved_changes: false,
    } as any;

    const baseState = {
      project: mockProject,
      drafts: [{ draft_id: "d1" } as any],
      transport: mockProject.transport,
      backend: null,
      busy: false,
      error: null,
    };

    // 1. Capture active event = true
    const activeState = reduceUiState(baseState, {
      type: "event",
      event: {
        type: "transport",
        transport: {
          ...mockProject.transport,
          playing: false,
          plugin_state_capture_active: true,
        },
      },
    });
    expect(activeState.transport?.plugin_state_capture_active).toBe(true);
    expect(activeState.busy).toBe(false); // No global busy requirement
    expect(activeState.project).toBe(mockProject);
    expect(activeState.drafts).toHaveLength(1);

    // 2. Capture ended event = false (normal action restored)
    const inactiveState = reduceUiState(activeState, {
      type: "event",
      event: {
        type: "transport",
        transport: {
          ...mockProject.transport,
          playing: false,
          plugin_state_capture_active: false,
        },
      },
    });
    expect(inactiveState.transport?.plugin_state_capture_active).toBe(false);
    expect(inactiveState.busy).toBe(false);

    // 3. Legacy/mock event without plugin_state_capture_active treats missing as false
    const legacyEventState = reduceUiState(activeState, {
      type: "event",
      event: {
        type: "transport",
        transport: {
          ...mockProject.transport,
          playing: false,
        },
      },
    });
    expect(legacyEventState.transport?.plugin_state_capture_active).toBe(false);
  });

  it("applies same-revision runtime snapshots without replacing project structure or drafts", () => {
    const tracks: DesktopState["tracks"] = [];
    const history: DesktopState["history"] = [];
    const project: DesktopState = {
      project_path: "/tmp/project",
      load_notice: null,
      sample_rate: 48000,
      tempo_bpm: 120,
      tempo_changes: [],
      meter_segments: [],
      sends: [],
      markers: [],
      prior_history: [],
      prior_history_truncated: false,
      can_undo: false,
      can_redo: false,
      backend: { state: "running", detail: "", events: [], sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 } },
      media_issues: [],
      recording: { recording: false, armed_track: null, input_source: null, input_level: 0, received_note: null, preview_frames: 0, monitor_dropped_events: 0, monitor_forward_failures: 0, dropped_samples: 0, count_in_bars: 0 },
      revision: 10,
      save_status_sequence: 1,
      has_unsaved_changes: true,
      plugin_state_capture_deferred: true,
      plugin_state_capture_incomplete: true,
      tracks,
      history,
      transport: {
        playing: false,
        position_sample: 0,
        musical: { bar: 1, beat: 1, tick: 0 },
        loop_enabled: false,
        loop_start: 0,
        loop_end: 0,
        metronome_enabled: false,
        metronome_volume: 1.0,
        plugin_state_capture_active: true,
      },
    };
    const drafts: Draft[] = [];
    const state = {
      project,
      drafts,
      transport: project.transport,
      backend: null,
      busy: false,
      error: "preserve me",
    };
    const runtimeProject = {
      ...project,
      recording: { ...project.recording, armed_track: "audio", input_source: "device", count_in_bars: 2, input_level: 0.5 },
      backend: { ...project.backend!, actual_sample_rate: 44_100 },
      has_unsaved_changes: false,
      plugin_state_capture_deferred: false,
      plugin_state_capture_incomplete: false,
      transport: { ...project.transport, plugin_state_capture_active: false },
    };

    const next = reduceUiState(state, { type: "runtime_snapshot", project: runtimeProject });

    expect(next.project?.recording).toBe(runtimeProject.recording);
    expect(next.project).toEqual({
      ...project,
      recording: runtimeProject.recording,
      has_unsaved_changes: false,
      plugin_state_capture_deferred: false,
      plugin_state_capture_incomplete: false,
    });
    const disarmed = reduceUiState(next, {
      type: "runtime_snapshot", project: { ...runtimeProject, recording: project.recording },
    });
    expect(disarmed.project?.recording).toBe(project.recording);
    expect(reduceUiState(next, {
      type: "runtime_snapshot", project: { ...runtimeProject, revision: 11, recording: project.recording },
    })).toBe(next);
    expect(next.project).toMatchObject({
      revision: 10,
      has_unsaved_changes: false,
      plugin_state_capture_deferred: false,
      plugin_state_capture_incomplete: false,
    });
    expect(next.project?.tracks).toBe(tracks);
    expect(next.project?.history).toBe(history);
    expect(next.transport?.plugin_state_capture_active).toBe(false);
    expect(next.drafts).toBe(drafts);
    expect(next.backend).toBe(runtimeProject.backend);
    expect(next.error).toBe("preserve me");

    const stale = reduceUiState(next, {
      type: "runtime_snapshot",
      project: { ...runtimeProject, revision: 9 },
    });
    expect(stale).toBe(next);

    const failedAutosave = reduceUiState(next, {
      type: "event",
      event: { type: "save_status", status: {
        revision: 10,
        save_status_sequence: 2,
        has_unsaved_changes: true,
        plugin_state_capture_deferred: false,
        plugin_state_capture_incomplete: true,
      } },
    });
    expect(failedAutosave.project?.plugin_state_capture_incomplete).toBe(true);
    expect(failedAutosave.project?.has_unsaved_changes).toBe(true);
    expect(failedAutosave.project?.tracks).toBe(tracks);
    expect(failedAutosave.drafts).toBe(drafts);
    expect(failedAutosave.transport).toBe(next.transport);
    const movedTransport = reduceUiState(failedAutosave, {
      type: "event",
      event: { type: "transport", transport: { ...failedAutosave.transport!, position_sample: 96_000 } },
    });
    const lateSnapshot = reduceUiState(movedTransport, {
      type: "runtime_snapshot", project: {
        ...runtimeProject,
        backend: { ...runtimeProject.backend, state: "stale backend" },
        transport: { ...runtimeProject.transport, position_sample: 0 },
        save_status_sequence: 1,
        recording: project.recording,
      },
    });
    expect(lateSnapshot.project?.plugin_state_capture_incomplete).toBe(true);
    expect(lateSnapshot.project?.has_unsaved_changes).toBe(true);
    expect(lateSnapshot.transport).toBe(movedTransport.transport);
    expect(lateSnapshot.transport?.position_sample).toBe(96_000);
    expect(lateSnapshot.backend).toBe(runtimeProject.backend);
    expect(lateSnapshot.project?.recording).toBe(runtimeProject.recording);
    const lateFullSnapshot = reduceUiState(failedAutosave, {
      type: "project", project: { ...runtimeProject, save_status_sequence: 1 },
    });
    expect(lateFullSnapshot.project?.plugin_state_capture_incomplete).toBe(true);
    expect(lateFullSnapshot.project?.save_status_sequence).toBe(2);
    const nextRevision = reduceUiState(failedAutosave, {
      type: "loaded", drafts, project: { ...runtimeProject, revision: 11, save_status_sequence: 1 },
    });
    expect(nextRevision.project?.revision).toBe(11);
    expect(nextRevision.project?.plugin_state_capture_incomplete).toBe(true);
    expect(nextRevision.project?.has_unsaved_changes).toBe(true);
    const differentProject = reduceUiState(failedAutosave, {
      type: "loaded", drafts: [], project: {
        ...runtimeProject, project_path: "/different.floatproj", save_status_sequence: 0,
      },
    });
    expect(differentProject.project?.plugin_state_capture_incomplete).toBe(false);
    expect(reduceUiState(failedAutosave, {
      type: "event",
      event: { type: "save_status", status: {
        revision: 9, save_status_sequence: 3, has_unsaved_changes: false,
        plugin_state_capture_deferred: false, plugin_state_capture_incomplete: false,
      } },
    })).toBe(failedAutosave);
  });

  it("handles pluginStateCaptureActive in transport_ack immediately without clobbering project/drafts", () => {
    const mockProject = { project_id: "p1", revision: 10 } as any;
    const initialTransport = {
      playing: false,
      position_sample: 0,
      musical: { bar: 1, beat: 1, tick: 0 },
      loop_enabled: false,
      loop_start: 0,
      loop_end: 0,
      metronome_enabled: false,
      metronome_volume: 1.0,
      plugin_state_capture_active: false,
    };
    const state = {
      project: mockProject,
      drafts: [{ draft_id: "d1" } as any],
      transport: initialTransport,
      backend: null,
      busy: false,
      error: null,
    };

    // Immediate transport_ack with capture active
    const ackActive = reduceUiState(state, {
      type: "transport_ack",
      playing: false,
      positionSample: 0,
      pluginStateCaptureActive: true,
    });
    expect(ackActive.transport?.plugin_state_capture_active).toBe(true);
    expect(ackActive.busy).toBe(false);
    expect(ackActive.project).toBe(mockProject);
    expect(ackActive.drafts).toHaveLength(1);

    // Immediate transport_ack with capture deactivated
    const ackInactive = reduceUiState(ackActive, {
      type: "transport_ack",
      playing: true,
      positionSample: 100,
      pluginStateCaptureActive: false,
    });
    expect(ackInactive.transport?.plugin_state_capture_active).toBe(false);
    expect(ackInactive.transport?.playing).toBe(true);
    expect(ackInactive.busy).toBe(false);
    expect(ackInactive.project).toBe(mockProject);
  });
});
