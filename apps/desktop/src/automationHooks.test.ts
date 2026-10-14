// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import {
  createUiSnapshot,
  installAutomationHooks,
  registerAutomationSource,
  type AutomationStateSource,
} from "./automationHooks";
import type { DesktopState, TrackDetail } from "./types";

describe("automationHooks", () => {
  beforeEach(() => {
    delete (window as unknown as Record<string, unknown>).__FLOAT_AUTOMATION__;
    delete (window as unknown as Record<string, unknown>).__FLOAT_UI_HEALTH__;
    document.body.innerHTML = "";
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("creates empty snapshot when source is null", () => {
    const snap = createUiSnapshot(null);
    expect(snap.revision).toBe(0);
    expect(snap.projectPath).toBeNull();
    expect(snap.sampleRate).toBe(48000);
    expect(snap.tempoBpm).toBe(120);
    expect(snap.tracks).toEqual([]);
    expect(snap.selection.selectedClipIds).toEqual([]);
    expect(snap.transport.playing).toBe(false);
    expect(snap.transport.positionSample).toBe(0);
    expect(snap.transport.musicalFormatted).toBe("1:1.000");
  });

  it("creates snapshot with tracks, clips, selection, and panels", () => {
    const mockTrack: TrackDetail = {
      track_id: "track-1",
      kind: "audio",
      name: "Audio 1",
      gain_db: -3.0,
      pan: 0.2,
      mute: false,
      solo: false,
      effects: [],
      plugin_health: [],
      automation: [],
      clips: [
        {
          clip_id: "clip-1",
          placement: { type: "absolute", start: 48000 },
          extent: { type: "samples", len: 96000 },
          content: {
            type: "audio",
            value: {
              media_id: "media-1",
              source_start: 0,
              source_len: 96000,
              stretch: { type: "none" },
            },
          },
          fades: { fade_in: null, fade_out: null },
          gain_db: 0,
        },
      ],
    };

    const mockProject: DesktopState = {
      project_path: "/test/project.floatproj",
      load_notice: "Loaded test",
      revision: 12,
      has_unsaved_changes: true,
      sample_rate: 48000,
      tempo_bpm: 120,
      tempo_changes: [],
      meter_segments: [],
      tracks: [mockTrack],
      sends: [],
      markers: [],
      history: [],
    prior_history: [],
    prior_history_truncated: false,
      can_undo: true,
      can_redo: false,
      transport: {
        playing: true,
        position_sample: 48000,
        musical: { bar: 2, beat: 1, tick: 0 },
        loop_enabled: true,
        loop_start: 0,
        loop_end: 192000,
        metronome_enabled: false,
        metronome_volume: 0.7,
      },
      backend: {
        state: "ready",
        detail: "Engine running",
        events: [],
        sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 },
      },
      media_issues: [],
      recording: {
        recording: false,
        armed_track: "track-1",
        input_source: null,
        input_level: 0,
        received_note: null,
        preview_frames: 0,
        monitor_dropped_events: 0,
        monitor_forward_failures: 0,
        dropped_samples: 0,
        count_in_bars: 0,
      },
    };

    const source: AutomationStateSource = {
      project: mockProject,
      transport: mockProject.transport,
      selectedClipIds: new Set(["clip-1"]),
      selectedTrackId: "track-1",
      lastSelectedClipId: "clip-1",
      showProjectStart: false,
      showSettings: true,
      showShortcutsHelp: false,
      paletteOpen: false,
      browserOpen: true,
      contextTab: "inspector",
      layoutProfile: "compose",
      settingsNotice: "Settings saved",
      settingsError: null,
      aiError: null,
    };

    const snap = createUiSnapshot(source);
    expect(snap.revision).toBe(12);
    expect(snap.projectPath).toBe("/test/project.floatproj");
    expect(snap.transport.playing).toBe(true);
    expect(snap.transport.positionSample).toBe(48000);
    expect(snap.transport.musicalFormatted).toBe("2:1.000");
    expect(snap.transport.loopEnabled).toBe(true);

    expect(snap.tracks.length).toBe(1);
    expect(snap.tracks[0].id).toBe("track-1");
    expect(snap.tracks[0].name).toBe("Audio 1");
    expect(snap.tracks[0].armed).toBe(true);
    expect(snap.tracks[0].selected).toBe(true);
    const differentSelection = createUiSnapshot({ ...source, selectedTrackId: "track-2",
      backend: { ...mockProject.backend, events: ["Xrun: budget exceeded"] } });
    expect(differentSelection.selection.selectedTrackId).toBe("track-2");
    expect(differentSelection.tracks[0].selected).toBe(false);
    expect(differentSelection.tracks[0].armed).toBe(true);
    expect(differentSelection.notices).toContain("Xrun: budget exceeded");
    expect(snap.tracks[0].clips.length).toBe(1);
    expect(snap.tracks[0].clips[0].id).toBe("clip-1");
    expect(snap.tracks[0].clips[0].name).toBe("Audio 1");
    expect(snap.tracks[0].clips[0].startSample).toBe(48000);
    expect(snap.tracks[0].clips[0].lengthSample).toBe(96000);
    expect(snap.tracks[0].clips[0].selected).toBe(true);

    // Musical placement/extent are canonical ticks (960 000 per beat), not beats.
    const musicalSource: AutomationStateSource = {
      ...source,
      project: {
        ...mockProject,
        tracks: [{
          ...mockTrack,
          clips: [{
            ...mockTrack.clips[0],
            clip_id: "clip-midi",
            placement: { type: "musical", start: 4 * 960_000 },
            extent: { type: "musical", len: 8 * 960_000 },
            content: { type: "midi", value: { local_start: 0, local_len: 8 * 960_000, notes: [], events: [] } },
          }],
        }],
        transport: { ...mockProject.transport, musical: { bar: 3, beat: 2, tick: 480_000 } },
      },
      transport: { ...mockProject.transport, musical: { bar: 3, beat: 2, tick: 480_000 } },
    };
    const musical = createUiSnapshot(musicalSource);
    // 120 BPM @ 48 kHz: one beat = 24 000 samples.
    expect(musical.tracks[0].clips[0].startSample).toBe(4 * 24_000);
    expect(musical.tracks[0].clips[0].lengthSample).toBe(8 * 24_000);
    expect(musical.tracks[0].clips[0].noteCount).toBe(0);
    expect(musical.transport.musicalFormatted).toBe("3:2.480");

    expect(snap.selection.selectedClipIds).toEqual(["clip-1"]);
    expect(snap.selection.selectedTrackId).toBe("track-1");
    expect(snap.openPanels.showSettings).toBe(true);
    expect(snap.openPanels.showProjectStart).toBe(false);
    expect(snap.notices).toContain("Loaded test");
    expect(snap.notices).toContain("Settings saved");
  });

  it("falls back to tagged media id when the pool asset is missing", () => {
    const track: TrackDetail = {
      track_id: "track-1",
      kind: "audio",
      name: "Audio 1",
      gain_db: 0,
      pan: 0,
      mute: false,
      solo: false,
      effects: [],
      plugin_health: [],
      automation: [],
      clips: [
        {
          clip_id: "clip-1",
          placement: { type: "absolute", start: 0 },
          extent: { type: "samples", len: 96000 },
          content: {
            type: "audio",
            value: {
              media_id: "missing-media",
              source_start: 0,
              source_len: 96000,
              stretch: { type: "none" },
            },
          },
          fades: { fade_in: null, fade_out: null },
          gain_db: 0,
        },
      ],
    };

    const project: DesktopState = {
      project_path: "/test/project.floatproj",
      load_notice: null,
      revision: 1,
      has_unsaved_changes: false,
      sample_rate: 48000,
      tempo_bpm: 120,
      tempo_changes: [],
      meter_segments: [],
      tracks: [track],
      sends: [],
      markers: [],
      history: [],
    prior_history: [],
    prior_history_truncated: false,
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
        detail: "Engine running",
        events: [],
        sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 },
      },
      media_issues: [],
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
    };

    const snap = createUiSnapshot({
      project,
      transport: project.transport,
      selectedClipIds: new Set(),
      lastSelectedClipId: null,
      showProjectStart: false,
      showSettings: false,
      showShortcutsHelp: false,
      paletteOpen: false,
      browserOpen: true,
      contextTab: "inspector",
      layoutProfile: "compose",
      settingsNotice: null,
      settingsError: null,
      aiError: null,
    });

    expect(snap.tracks[0].clips[0].mediaId).toBe("missing-media");
  });

  it("installs window.__FLOAT_AUTOMATION__ and hooks state source", () => {
    installAutomationHooks(true);
    expect(window.__FLOAT_AUTOMATION__).toBeDefined();

    registerAutomationSource(() => ({
      project: null,
      transport: null,
      selectedClipIds: new Set(),
      lastSelectedClipId: null,
      showProjectStart: true,
      showSettings: false,
      showShortcutsHelp: false,
      paletteOpen: false,
      browserOpen: true,
      contextTab: "inspector",
      layoutProfile: "compose",
      settingsNotice: null,
      settingsError: null,
      aiError: null,
    }));

    const snap = window.__FLOAT_AUTOMATION__!.snapshot();
    expect(snap.revision).toBe(0);
    expect(snap.openPanels.showProjectStart).toBe(true);
  });

  it("collects data-testid actions from DOM", () => {
    installAutomationHooks(true);
    document.body.innerHTML = `
      <div>
        <button data-testid="add-audio-track" aria-label="Add Audio Track">Add Track</button>
        <button data-testid="play-btn" disabled>Play</button>
        <div data-testid="statusbar-tracks" data-track-count="2">Tracks: 2</div>
      </div>
    `;

    const actions = window.__FLOAT_AUTOMATION__!.actions();
    const testIds = actions.map((a) => a.testId).filter(Boolean);
    expect(testIds).toContain("add-audio-track");
    expect(testIds).toContain("play-btn");
    expect(testIds).toContain("statusbar-tracks");

    const playBtn = actions.find((a) => a.testId === "play-btn");
    expect(playBtn?.disabled).toBe(true);
  });
});
