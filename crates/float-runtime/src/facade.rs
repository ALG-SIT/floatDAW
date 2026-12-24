use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::events::EventSink;

use float_core::{
    ActionId, ActionSource, Actor, AddClip, AddMediaAsset, AddTrack, ApplyContext,
    AudioClipContent, Batch, BeatTick, ClipContent, ClipExtent, ClipId, ClipPlacement, Command,
    CommandImpl, CommandPolicy, DeleteClip, InstanceId, MediaId, MidiClipContent, MixerState,
    PermissionClass, PermissionLevel, Project, ProjectRevision, SampleTime, SetLoopRegion,
    StretchMode, TICKS_PER_QUARTER, Timestamp, Track, TrackId, TrackKind, TrackMixState,
    TrackParam, command_capability,
};
use float_engine::{
    AudioCaptureGate, AudioCaptureMonitor, AudioInputAdapter, AudioInputStream,
    AudioRecordingWriter, CpalBackend, EngineServiceThread, EngineServiceThreadError, ExportConfig,
    ExportProgress, InjectedMidiEvent, InjectedMidiInput, InputDeviceInfo, InputStreamRequest,
    MidiCaptureGate, MidiCaptureMonitor, MidiInputStream, MidiRecordingWriter, OwnedRecordedAudio,
    RecordingError, RecordingStatus, open_file_input_with_metadata,
};
use float_media::MediaImportService;
use float_media::MissingFileResolution;
use float_tools::{
    CommitView, ComparePreviewResult, DiffSummary, DraftView, HistoryEntryView, ParameterMetadata,
    PreviewResult, ProjectOverview, ProposalResult, RejectDraftResult, SampleRange,
    SemanticDiversifyResult, SemanticSearchResult, ToolApi, ToolError, TrackDetail,
    TransportStateView,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

const MAX_UI_BATCH_SIZE: usize = 64;

pub(crate) fn advance_musical_bars(
    meter_map: &float_core::MeterMap,
    start: BeatTick,
    bars: u32,
) -> Result<BeatTick, float_core::TimeModelError> {
    let mut cursor = start;
    for _ in 0..bars {
        let signature = meter_map.time_signature_at(cursor);
        let ticks_per_beat = TICKS_PER_QUARTER
            .checked_mul(4)
            .and_then(|ticks| ticks.checked_div(i64::from(signature.denominator())))
            .ok_or(float_core::TimeModelError::ArithmeticOverflow { kind: "BeatTick" })?;
        let bar_ticks = ticks_per_beat
            .checked_mul(i64::from(signature.numerator()))
            .ok_or(float_core::TimeModelError::ArithmeticOverflow { kind: "BeatTick" })?;
        let nominal_end = cursor.checked_add(bar_ticks)?;
        cursor = meter_map
            .segments()
            .iter()
            .map(float_core::MeterSegment::start_beat)
            .find(|change| *change > cursor && *change < nominal_end)
            .unwrap_or(nominal_end);
    }
    Ok(cursor)
}

fn midi_channel_event(
    track: TrackId,
    message: float_engine::MidiInputEvent,
) -> Option<float_engine::RtEvent> {
    let family = message.status & 0xf0;
    // Polyphonic key pressure (0xA0) is outside the engine's RtEvent MIDI
    // contract. Ignore it here so an unsupported controller message does not
    // fail closed and stop monitoring later notes for the armed take.
    if !matches!(family, 0x80 | 0x90 | 0xb0 | 0xc0 | 0xd0 | 0xe0)
        || message.data1 > 0x7f
        || message.data2 > 0x7f
    {
        return None;
    }
    Some(float_engine::RtEvent::MidiChannelMessage {
        track,
        status: message.status,
        data1: message.data1,
        data2: message.data2,
    })
}

mod file_import;
mod recording_waveform;
use recording_waveform::Waveform;

pub use file_import::{ImportFileInfo, ImportFileKind, ImportTempoApplied, ImportTempoSource};

#[cfg(test)]
mod midi_channel_event_tests {
    use super::*;

    fn message(status: u8, data1: u8, data2: u8) -> float_engine::MidiInputEvent {
        float_engine::MidiInputEvent {
            sample_offset: 0,
            status,
            data1,
            data2,
        }
    }

    #[test]
    fn preserves_channel_voice_status_and_payload_for_note_and_program_messages() {
        let track = TrackId::from_uuid(Uuid::from_u128(0xabc));
        assert_eq!(
            midi_channel_event(track, message(0x93, 60, 100)),
            Some(float_engine::RtEvent::MidiChannelMessage {
                track,
                status: 0x93,
                data1: 60,
                data2: 100,
            })
        );
        assert_eq!(
            midi_channel_event(track, message(0xc2, 12, 0)),
            Some(float_engine::RtEvent::MidiChannelMessage {
                track,
                status: 0xc2,
                data1: 12,
                data2: 0,
            })
        );
    }

    #[test]
    fn rejects_system_status_and_invalid_channel_data() {
        let track = TrackId::from_uuid(Uuid::from_u128(0xabd));
        assert!(midi_channel_event(track, message(0xf8, 0, 0)).is_none());
        assert!(midi_channel_event(track, message(0x90, 0x80, 1)).is_none());
    }

    #[test]
    fn ignores_unsupported_polyphonic_aftertouch_without_disabling_later_notes() {
        let track = TrackId::from_uuid(Uuid::from_u128(0xabe));
        assert!(midi_channel_event(track, message(0xa0, 60, 100)).is_none());
        assert!(midi_channel_event(track, message(0x90, 60, 100)).is_some());
    }
}

/// JSON waveform response carrying explicit covered source bounds.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PeakQueryView {
    /// Number of channels available in the source media.
    pub channels: u16,
    /// Waveform peak values.
    pub data: Vec<f32>,
    /// First covered source frame.
    pub start_frame: u64,
    /// End of the covered source range.
    pub end_frame: u64,
    /// Whether the requested range was limited.
    pub clamped: bool,
}

/// SR mode reported in the backend status.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrModeView {
    /// Whether a rubato resampler is active between the engine and the device output.
    pub is_resampled: bool,
    /// Device output sample rate (may differ from project SR when resampled).
    pub device_sr: u32,
    /// Project timeline sample rate.
    pub project_sr: u32,
}

/// Audio backend status exposed without CPAL types.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendStatusView {
    /// Stable coarse backend state.
    pub state: String,
    /// Human-readable backend detail.
    pub detail: String,
    /// Recent structured backend events rendered as diagnostics.
    pub events: Vec<String>,
    /// Sample rate negotiation result.
    pub sr_mode: SrModeView,
    /// Actual sample rate of the running audio stream.
    pub actual_sample_rate: Option<u32>,
    /// Actual buffer size of the running audio stream.
    pub actual_buffer_size: Option<u32>,
}

/// Core-derived bar, beat, and tick position.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MusicalPositionView {
    /// One-based bar number.
    pub bar: u64,
    /// One-based beat number within the bar.
    pub beat: u64,
    /// Zero-based tick offset within the beat.
    pub tick: u64,
}

/// Runtime transport state with both sample and musical positions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TransportView {
    /// Whether playback advancement is active.
    pub playing: bool,
    /// Whether stopped plug-in state acquisition temporarily reserves transport.
    #[serde(default)]
    pub plugin_state_capture_active: bool,
    /// Absolute project sample.
    pub position_sample: u64,
    /// Rust/Core-derived musical display position.
    pub musical: MusicalPositionView,
    /// Whether loop playback is enabled.
    pub loop_enabled: bool,
    /// Loop start sample.
    pub loop_start: u64,
    /// Loop end sample.
    pub loop_end: u64,
    /// Whether notes active at seek/wrap positions are chased.
    pub note_chase_enabled: bool,
    /// Whether the metronome click is enabled.
    pub metronome_enabled: bool,
    /// The metronome click volume.
    pub metronome_volume: f32,
}

/// Post-fader stereo peak for one track, in linear amplitude.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackMeterView {
    /// Track supplying these levels.
    pub track_id: TrackId,
    /// Left-channel peak.
    pub peak_l: f32,
    /// Right-channel peak.
    pub peak_r: f32,
}

/// One live negotiated audio bus exposed to the desktop UI.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginBusEndpointView {
    /// Zero-based bus index.
    pub index: u32,
    /// Host-visible bus name.
    pub name: String,
    /// Negotiated channel count.
    pub channels: u32,
    /// Whether this bus is active in the live graph.
    pub active: bool,
    /// Whether this is the primary program bus.
    pub main: bool,
    /// Whether this input is a sidechain.
    pub sidechain: bool,
}

/// Live bus layout for one persisted plug-in instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginBusLayoutView {
    /// Stable plug-in instance identifier.
    pub instance_id: float_core::InstanceId,
    /// Track containing the plug-in chain slot.
    pub track_id: TrackId,
    /// Backend-qualified plug-in identifier.
    pub plugin_name: String,
    /// Live audio input buses, including sidechains.
    pub inputs: Vec<PluginBusEndpointView>,
    /// Live audio output buses, including auxiliary outputs.
    pub outputs: Vec<PluginBusEndpointView>,
    /// Live plug-in latency in samples.
    pub latency_samples: u32,
}

/// Returns the display name used in plug-in diagnostics.
pub fn friendly_plugin_name(plugin_id: &float_core::PluginId) -> String {
    let identifier = plugin_id.id.as_str();
    if plugin_id.backend == float_core::PluginBackendKind::Vst3
        && let Some(descriptor) = float_plugin::cached_vst3_descriptor(identifier)
        && !descriptor.name.trim().is_empty()
        && !descriptor.name.contains(['/', '\\'])
    {
        return descriptor.name;
    }
    if plugin_id.backend == float_core::PluginBackendKind::Vst3
        && let Some(target) = float_plugin::resolve_vst3_target(identifier)
        && let Some(stem) = target.bundle.file_stem().and_then(|stem| stem.to_str())
        && !stem.is_empty()
    {
        return stem.to_owned();
    }
    if plugin_id.backend == float_core::PluginBackendKind::BuiltIn {
        return identifier
            .strip_prefix("builtin:")
            .unwrap_or(identifier)
            .rsplit(':')
            .next()
            .unwrap_or(identifier)
            .to_owned();
    }
    // Native identifiers may contain an absolute bundle path. Keep only its final
    // file stem; if the provider uses an opaque identifier, expose the backend label.
    if identifier.contains('/') || identifier.contains('\\') {
        let normalized = identifier.replace('\\', "/");
        if let Some(stem) = Path::new(&normalized)
            .file_stem()
            .and_then(|stem| stem.to_str())
            && !stem.is_empty()
        {
            return stem.to_owned();
        }
    }
    match plugin_id.backend {
        float_core::PluginBackendKind::Au => "Audio Unit".to_owned(),
        float_core::PluginBackendKind::Vst3 => "VST3 plug-in".to_owned(),
        float_core::PluginBackendKind::Clap => "CLAP plug-in".to_owned(),
        float_core::PluginBackendKind::BuiltIn => unreachable!("handled above"),
    }
}

fn plugin_bus_layout_views(
    snapshot: &float_engine::PluginBusLayoutSnapshot,
) -> Vec<PluginBusLayoutView> {
    let mut layouts = Vec::new();
    for track in snapshot.tracks() {
        for effect in &track.effects {
            let Some(descriptor) = snapshot.descriptors().get(&effect.instance_id) else {
                // A missing live descriptor means the instance is unavailable or
                // bypassed; exposing a guessed bus would misrepresent routing.
                continue;
            };
            let endpoint = |bus: &float_engine::PluginBusInfo| PluginBusEndpointView {
                index: bus.index,
                name: bus.name.clone(),
                channels: bus.channels,
                active: bus.active,
                main: bus.is_main,
                sidechain: bus.is_sidechain,
            };
            layouts.push(PluginBusLayoutView {
                instance_id: effect.instance_id,
                track_id: track.track_id,
                plugin_name: friendly_plugin_name(&effect.plugin_id),
                inputs: descriptor.inputs.iter().map(endpoint).collect(),
                outputs: descriptor.outputs.iter().map(endpoint).collect(),
                latency_samples: descriptor.latency_samples,
            });
        }
    }
    layouts
}

#[cfg(test)]
mod plugin_bus_layout_tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn native_name_fallbacks_keep_windows_and_unix_paths_out_of_titles() {
        for (id, expected) in [
            (r"C:\private\plug-ins\Massive X.vst3", "Massive X"),
            ("/private/plug-ins/Product.vst3", "Product"),
            ("FEDCBA9876543210FEDCBA9876543210", "VST3 plug-in"),
        ] {
            assert_eq!(
                friendly_plugin_name(&float_core::PluginId {
                    backend: float_core::PluginBackendKind::Vst3,
                    id: id.into(),
                }),
                expected
            );
        }
    }

    #[test]
    fn joins_nonempty_live_descriptor_without_exposing_provider_path() {
        let instance_id = float_core::InstanceId::from_uuid(Uuid::new_v4());
        let track_id = TrackId::from_uuid(Uuid::new_v4());
        let snapshot = float_engine::PluginBusLayoutSnapshot::from_parts(
            vec![float_engine::PluginBusTrackProjection {
                track_id,
                effects: vec![float_engine::PluginBusEffectProjection {
                    instance_id,
                    plugin_id: float_core::PluginId {
                        backend: float_core::PluginBackendKind::Vst3,
                        id: "/private/plug-ins/Example.vst3".to_owned(),
                    },
                }],
            }],
            float_core::ProjectRevision::new(12),
            HashMap::from([(
                instance_id,
                float_engine::PluginBusDescriptor {
                    inputs: vec![float_engine::PluginBusInfo {
                        index: 0,
                        channels: 2,
                        name: "Main In".to_owned(),
                        role: float_engine::PluginBusRole::Main,
                        active: true,
                        is_main: true,
                        is_sidechain: false,
                        supports_mono: true,
                        supports_stereo: true,
                    }],
                    outputs: vec![float_engine::PluginBusInfo {
                        index: 1,
                        channels: 1,
                        name: "Aux Out".to_owned(),
                        role: float_engine::PluginBusRole::Auxiliary,
                        active: true,
                        is_main: false,
                        is_sidechain: false,
                        supports_mono: true,
                        supports_stereo: false,
                    }],
                    latency_samples: 37,
                },
            )]),
        );

        let layouts = plugin_bus_layout_views(&snapshot);
        assert_eq!(layouts.len(), 1);
        let layout = &layouts[0];
        assert_eq!(layout.instance_id, instance_id);
        assert_eq!(layout.track_id, track_id);
        assert_eq!(layout.plugin_name, "Example");
        assert_eq!(layout.inputs[0].index, 0);
        assert_eq!(layout.inputs[0].name, "Main In");
        assert_eq!(layout.outputs[0].channels, 1);
        assert!(!layout.outputs[0].main);
        assert_eq!(layout.latency_samples, 37);
        let encoded = serde_json::to_string(layout).unwrap();
        assert!(!encoded.contains("/private/plug-ins"));
        assert_eq!(plugin_bus_layout_views(&snapshot), layouts);
    }
}

/// Master loudness and true-peak values calculated outside the RT callback.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MasterMeterView {
    /// Momentary loudness in LUFS.
    pub lufs_m: f32,
    /// Short-term loudness in LUFS.
    pub lufs_s: f32,
    /// Integrated loudness in LUFS.
    pub lufs_i: f32,
    /// True peak in decibels.
    pub true_peak_db: f32,
}

/// Peak gain reduction for one built-in dynamics effect instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GainReductionView {
    /// Processor reporting the reduction.
    pub instance_id: float_core::InstanceId,
    /// Gain reduction in decibels.
    pub gain_reduction_db: f32,
}

/// Fixed-bin FFT magnitude view of the latest master output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MasterSpectrumView {
    /// Analysis sample rate in hertz.
    pub sample_rate: u32,
    /// Number of samples in the transform.
    pub fft_size: usize,
    /// Frequency spacing between bins in hertz.
    pub bin_hz: f32,
    /// Bin levels in decibels.
    pub magnitudes_db: Vec<f32>,
}

/// One `history.jsonl` line recorded before this session opened the project.
///
/// v3 §8.1 keeps `history.jsonl` as an audit aid: it stores labels and command
/// kinds, not the forward commands or inverse diffs that Undo needs. Prior
/// sessions can therefore be shown but never undone, which is why these entries
/// are a separate field from the undoable in-session `history`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriorHistoryEntryView {
    /// Monotonic history entry id recorded by the session that wrote the line.
    pub history_entry_id: u64,
    /// Project revision after that commit.
    pub revision: u64,
    /// `"user"` or `"ai"`.
    pub actor: String,
    /// Untrusted label stored only as data.
    pub label: String,
    /// Stable command kinds committed by the batch.
    pub command_kinds: Vec<String>,
    /// Timestamp supplied by the writing session.
    pub timestamp: i64,
}

/// Immutable state returned to the single React webview.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesktopStateView {
    /// Stable identity of the open project, independent of its document path.
    pub project_id: float_core::ProjectId,
    /// Active directory-form project.
    pub project_path: PathBuf,
    /// Caller-visible load fallback or startup decision.
    pub load_notice: Option<String>,
    /// Current committed project revision.
    pub revision: u64,
    /// Whether the current revision or single-file production state differs from the last save.
    pub has_unsaved_changes: bool,
    /// Stop and save again to capture vendor editor state deferred during playback.
    #[serde(default)]
    pub plugin_state_capture_deferred: bool,
    /// Some vendor state could not be captured; the previous state reference remains intact.
    #[serde(default)]
    pub plugin_state_capture_incomplete: bool,
    /// Monotonic order of the last completed capture outcome in this session.
    pub save_status_sequence: u64,
    /// Project timeline sample rate.
    pub sample_rate: u32,
    /// Tempo at musical origin, retained for compact transport controls.
    pub tempo_bpm: f64,
    /// Ordered editable tempo changes with canonical sample anchors.
    pub tempo_changes: Vec<float_core::TempoSegment>,
    /// Ordered meter sections used by timeline and piano-roll grid projection.
    pub meter_segments: Vec<float_core::MeterSegment>,
    /// Complete Phase 0 track views.
    pub tracks: Vec<TrackDetail>,
    /// Output groups and their members.
    pub track_groups: Vec<float_core::TrackOutputGroup>,
    /// Mixer send routes, including pre/post-fader tap selection.
    pub sends: Vec<float_core::SendRoute>,
    /// Project-level markers.
    pub markers: Vec<float_core::Marker>,
    /// Key signatures and chord track.
    #[serde(default)]
    pub harmony: float_core::Harmony,
    /// Newest-first applied User/AI history for this session (undoable).
    pub history: Vec<HistoryEntryView>,
    /// Unapplied session history in replay order (next redo first).
    #[serde(default)]
    pub redo_history: Vec<HistoryEntryView>,
    /// Newest-first audit entries recorded before this session (not undoable).
    pub prior_history: Arc<Vec<PriorHistoryEntryView>>,
    /// True when the audit log was cut short by a corrupted line.
    pub prior_history_truncated: bool,
    /// Whether snapshot undo is available.
    pub can_undo: bool,
    /// Whether snapshot redo is available.
    pub can_redo: bool,
    /// Current runtime transport state.
    pub transport: TransportView,
    /// Backend-neutral audio status.
    pub backend: BackendStatusView,
    /// v3 §10.2 Phase 1: pool assets with missing originals or proxies.
    pub media_issues: Vec<MediaIssueView>,
    /// Runtime-only recording/arm state.
    pub recording: RecordingStatus,
}

/// Minimal project state retained by the UI event pump between committed revisions.
///
/// `Project` is structurally shared, so cloning it here is cheap. Keeping this projection avoids
/// rebuilding every track, clip, history entry, and plug-in parameter description merely to
/// convert the live sample cursor into bars and beats.
#[derive(Clone)]
pub(crate) struct UiEventProjection {
    project: Project,
    revision: u64,
}

/// Runtime-only durability projection delivered even when revision is unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SaveStatusView {
    pub revision: u64,
    pub save_status_sequence: u64,
    pub has_unsaved_changes: bool,
    pub plugin_state_capture_deferred: bool,
    pub plugin_state_capture_incomplete: bool,
}

#[derive(Default)]
struct SavedState {
    revision: Option<u64>,
    last_manual_sequence: u64,
    last_capture_sequence: u64,
    deferred: bool,
    incomplete: bool,
    recovery_ahead_of_manifest: bool,
}

impl SavedState {
    fn accept_capture(
        &mut self,
        sequence: u64,
        deferred: bool,
        incomplete: bool,
        recovery_ahead_of_manifest: bool,
    ) {
        if sequence > self.last_capture_sequence {
            self.last_capture_sequence = sequence;
            // Recovery-only autosaves can report a new problem, but a successful
            // recovery generation does not update the committed manifest. Keep
            // explicit-save warnings until a newer manual save proves durability.
            self.deferred |= deferred;
            self.incomplete |= incomplete;
            self.recovery_ahead_of_manifest |= recovery_ahead_of_manifest;
        }
    }

    fn accept_manual(&mut self, sequence: u64, revision: u64, deferred: bool, incomplete: bool) {
        if sequence > self.last_capture_sequence {
            self.last_capture_sequence = sequence;
            if deferred || incomplete {
                // A newer manual save replaces the previous deferred outcome:
                // for example, a capture deferred while recording may complete
                // (or fail as incomplete) after recording stops. Incomplete
                // state remains sticky until a complete manual save proves it
                // was durably captured.
                self.deferred = deferred;
                self.incomplete |= incomplete;
            } else {
                self.deferred = false;
                self.incomplete = false;
                self.recovery_ahead_of_manifest = false;
            }
        }
        if sequence > self.last_manual_sequence {
            self.last_manual_sequence = sequence;
            self.revision = Some(revision);
        }
    }

    fn view(&self, revision: u64) -> SaveStatusView {
        SaveStatusView {
            revision,
            save_status_sequence: self.last_capture_sequence,
            has_unsaved_changes: self.revision != Some(revision)
                || self.deferred
                || self.incomplete
                || self.recovery_ahead_of_manifest,
            plugin_state_capture_deferred: self.deferred,
            plugin_state_capture_incomplete: self.incomplete,
        }
    }
}

#[cfg(test)]
mod saved_state_tests {
    use super::SavedState;

    #[test]
    fn completion_order_fences_late_manual_and_autosave_replies() {
        let mut state = SavedState::default();
        state.accept_manual(2, 10, false, false);
        state.accept_capture(1, false, true, false); // An older autosave reply arrives late.
        assert!(!state.view(10).has_unsaved_changes);
        assert!(!state.view(10).plugin_state_capture_incomplete);
        state.accept_capture(4, false, true, false);
        state.accept_manual(3, 11, false, false); // Earlier manual save cannot clear newer failure.
        assert!(state.view(11).plugin_state_capture_incomplete);
        state.accept_manual(2, 9, false, false); // Nor move the manual commit point backwards.
        assert_eq!(state.revision, Some(11));
        state.accept_capture(5, false, false, false); // Recovery success cannot clear a newer manual-save warning.
        assert!(state.view(12).plugin_state_capture_incomplete);
        assert!(state.view(12).has_unsaved_changes);
        assert_eq!(state.revision, Some(11));
        state.accept_manual(6, 12, false, false);
        assert!(!state.view(12).has_unsaved_changes);
    }

    #[test]
    fn recovery_autosave_cannot_clear_manual_capture_warning() {
        let mut state = SavedState::default();
        state.accept_manual(1, 7, true, true);

        // A complete recovery autosave is not a complete explicit manifest save.
        state.accept_capture(2, false, false, false);
        let recovered = state.view(7);
        assert!(recovered.has_unsaved_changes);
        assert!(recovered.plugin_state_capture_deferred);
        assert!(recovered.plugin_state_capture_incomplete);

        state.accept_manual(3, 7, true, false);
        let still_deferred = state.view(7);
        assert!(still_deferred.plugin_state_capture_deferred);
        assert!(still_deferred.plugin_state_capture_incomplete);

        // A later failed capture can raise warnings, but only a newer successful
        // manual save may clear them and advance the manual commit point.
        state.accept_capture(4, false, true, false);
        assert!(state.view(7).plugin_state_capture_incomplete);
        state.accept_manual(5, 7, false, false);
        let saved = state.view(7);
        assert!(!saved.has_unsaved_changes);
        assert!(!saved.plugin_state_capture_deferred);
        assert!(!saved.plugin_state_capture_incomplete);
    }

    #[test]
    fn stopped_partial_manual_save_clears_old_deferred_but_keeps_incomplete() {
        let mut state = SavedState::default();
        state.accept_manual(1, 7, true, false);
        assert!(state.view(7).plugin_state_capture_deferred);

        // After transport stops, capture is attempted instead of deferred, but
        // one unavailable plug-in still makes the result incomplete.
        state.accept_manual(2, 7, false, true);
        let stopped = state.view(7);
        assert!(!stopped.plugin_state_capture_deferred);
        assert!(stopped.plugin_state_capture_incomplete);
        assert!(stopped.has_unsaved_changes);

        // Only a later complete manual save clears the sticky incomplete state.
        state.accept_manual(3, 7, false, false);
        let complete = state.view(7);
        assert!(!complete.plugin_state_capture_deferred);
        assert!(!complete.plugin_state_capture_incomplete);
        assert!(!complete.has_unsaved_changes);
    }

    #[test]
    fn recovery_only_plugin_state_is_unsaved_until_a_complete_manual_save() {
        let mut state = SavedState::default();
        state.accept_manual(1, 7, false, false);
        assert!(!state.view(7).has_unsaved_changes);

        // The autosave has a new opaque blob but the manual manifest still points
        // at the previous one, even though the arrangement revision is unchanged.
        state.accept_capture(2, false, false, true);
        assert!(state.view(7).has_unsaved_changes);
        assert!(!state.view(7).plugin_state_capture_incomplete);

        // A delayed earlier manual reply cannot clear this recovery-only change.
        state.accept_manual(1, 7, false, false);
        assert!(state.view(7).has_unsaved_changes);

        state.accept_manual(3, 7, false, false);
        assert!(!state.view(7).has_unsaved_changes);
        assert!(!state.view(7).plugin_state_capture_incomplete);
    }
}

/// One missing-media report routed to the resolver UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaIssueView {
    /// Affected pool asset.
    pub media_id: MediaId,
    /// Project-relative proxy reference.
    pub proxy_ref: String,
    /// Whether the proxy file is missing.
    pub proxy_missing: bool,
    /// Recorded original reference, when any.
    pub original_ref: Option<String>,
    /// Whether the referenced original is missing.
    pub original_missing: bool,
    /// Current storage ownership mode (serialized snake_case).
    pub storage_mode: float_core::MediaStorageMode,
}

/// UI-selected missing-file resolution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum MediaResolutionAction {
    /// Re-link the original to a relocated file (hash verified).
    Relink {
        /// New original path.
        path: PathBuf,
    },
    /// Keep playing from the proxy (`ProxyOnlyRecovered`).
    ContinueWithProxy,
    /// Detach the original and keep a placeholder.
    SilencePlaceholder,
}

/// Runtime transport action accepted by the thin façade.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum TransportAction {
    /// Start playback.
    Play,
    /// Stop playback.
    Stop,
    /// Seek to one absolute project sample.
    Seek {
        /// Absolute project sample.
        sample: u64,
    },
    /// Set transport loop region.
    SetLoop {
        /// Whether loop playback is enabled.
        enabled: bool,
        /// Loop start sample.
        start_sample: u64,
        /// Loop end sample.
        end_sample: u64,
    },
}

/// Result of a snapshot undo or redo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryMoveView {
    /// Revision after the snapshot move.
    pub revision: u64,
    /// Applied forward or reverse diff summary.
    pub diff_summary: DiffSummary,
}

fn ledger_error<E: Into<DesktopError>>(
    error: crate::transport_toggle::LedgerError<E>,
) -> DesktopError {
    use crate::transport_toggle::LedgerError;
    match error {
        LedgerError::Toggle(error) => error.into(),
        LedgerError::InvalidId => DesktopError::InvalidTransportRequest,
        LedgerError::UnknownClient => DesktopError::UnknownTransportClient,
        LedgerError::WrongSource => DesktopError::WrongTransportSource,
        LedgerError::Stale => DesktopError::StaleTransportRequest,
        LedgerError::Full => DesktopError::TransportClientsFull,
        LedgerError::Closed => DesktopError::TransportSealed,
    }
}

/// `register`/`release` cannot fail inside the toggle closure; this only satisfies the shared mapping.
impl From<()> for DesktopError {
    fn from((): ()) -> Self {
        DesktopError::StateLock
    }
}

/// Machine-readable approval requirement for a structural edit or history move.
#[derive(Clone, Debug, Serialize)]
pub struct EditConfirmationDetails {
    code: &'static str,
    /// Display labels for outgoing plug-ins whose live state is unavailable.
    pub unavailable_plugins: Vec<String>,
}

impl DesktopError {
    /// Describes a refusal by the playing graph, including whether to retry it.
    pub fn graph_activation_refusal(&self) -> Option<ToolError> {
        let Self::Service(EngineServiceThreadError::Service(error)) = self else {
            return None;
        };
        float_tools::graph_activation_refusal(error)
    }

    /// Extracts structured confirmation details when an edit requires them.
    pub fn edit_confirmation(&self) -> Option<EditConfirmationDetails> {
        if let Self::Service(EngineServiceThreadError::Service(
            float_engine::EngineServiceError::Command(
                float_core::CommandError::ConfirmationRequired {
                    unavailable_plugins,
                    ..
                },
            ),
        )) = self
        {
            Some(EditConfirmationDetails {
                code: "confirmation_required",
                unavailable_plugins: unavailable_plugins.clone(),
            })
        } else {
            None
        }
    }
}

/// Desktop façade failures converted to controlled IPC strings.
#[derive(Debug, Error)]
pub enum DesktopError {
    /// Arrangement was saved, but a vendor state capture still needs retry.
    #[error(
        "The arrangement was saved, but some plug-in state could not be captured. Retry unavailable plug-ins and save again; the current project remains open."
    )]
    PluginStateIncomplete,
    /// Shared Tool API failure.
    #[error(transparent)]
    Tool(#[from] ToolError),
    /// Engine Service thread failure.
    #[error(transparent)]
    Service(#[from] EngineServiceThreadError),
    /// WAV import failure.
    #[error(transparent)]
    Media(#[from] float_media::MediaError),
    /// Clip model construction failure.
    #[error(transparent)]
    Clip(#[from] float_core::ClipModelError),
    /// Project snapshot construction failure.
    #[error(transparent)]
    Project(#[from] float_core::ProjectError),
    /// Timeline conversion failure.
    #[error(transparent)]
    Time(#[from] float_core::TimeModelError),
    /// Shared desktop status lock was poisoned.
    #[error("desktop state lock failed")]
    StateLock,
    /// A transport toggle request carried an unusable request id.
    #[error("The transport toggle request id is invalid.")]
    InvalidTransportRequest,
    /// A transport toggle retry was older than the client's newest committed request.
    #[error("The transport toggle request is older than a newer one and was not applied.")]
    StaleTransportRequest,
    /// Too many distinct transport clients are registered for this project session.
    #[error("Too many live transport toggle clients; close one and register again.")]
    TransportClientsFull,
    /// The transport registration ticket is unknown (never issued here, retired, or from another project).
    #[error("The transport toggle ticket is unknown or was retired; register again.")]
    UnknownTransportClient,
    /// The project session is being handed off or shut down; nothing may register or toggle any more.
    #[error("The project is being handed off; the transport toggle was not applied.")]
    TransportSealed,
    /// The transport ticket belongs to a different window or editor.
    #[error("The transport toggle ticket belongs to another source.")]
    WrongTransportSource,
    /// The engine refused an automation preview for the requested target/value.
    #[error("the automation preview was refused")]
    AutomationPreviewRefused,
    /// Imported WAV length did not fit the Phase 0 sample domain.
    #[error("selected media has too many frames for the Phase 0 clip model")]
    MediaTooLong,
    /// Stretch would exceed the import path's duration expansion limit.
    #[error("loop import stretch factor exceeds 20")]
    ImportStretchTooLarge,
    /// The destructive-only façade received a safe batch.
    #[error("the batch does not contain a destructive command")]
    NotDestructive,
    /// The single-file project could not be written from its working copy.
    #[error(
        "The project was saved to its working copy, but the project file could not be written. Check free space and write access, then save again."
    )]
    Container(#[from] float_persist::container::ContainerError),
    /// The project is already a single-file project; there is nothing to convert.
    #[error("this project is already a single file")]
    AlreadySingleFile,
    /// The conversion target exists, is not a `.floatproj` path, or lies inside the project.
    #[error(
        "choose a new .floatproj file name outside the project folder; replacing an existing file is not supported"
    )]
    InvalidConversionTarget,
    /// The single-file copy could not be written. The open project is unchanged.
    #[error(
        "The single-file copy could not be written. The open project is unchanged; check free space and write access, then try again."
    )]
    ConversionFailed(float_persist::container::ContainerError),
    /// Input capture or recording finalization failed.
    #[error(transparent)]
    Recording(#[from] RecordingError),
    /// The import operation was cancelled by the user.
    #[error("import operation was cancelled")]
    Cancelled,
    /// The runtime is tearing down or handing the project off; no new imports may start.
    #[error("imports are shutting down")]
    ImportsShuttingDown,
    /// Consolidation requires one or more audio clips on exactly one track.
    #[error("consolidate requires audio clips from one track")]
    #[allow(dead_code)]
    InvalidConsolidation,
    /// Empty MIDI clips can only be created on MIDI tracks.
    #[error("MIDI clips can only be created on a MIDI track")]
    InvalidMidiClipTarget,
    /// A sample load named no files to load.
    #[error("no samples were given to load")]
    NoSamplesToLoad,
    /// Empty MIDI clip length is deliberately bounded at the IPC boundary.
    #[error("MIDI clip bars must be between 1 and 64")]
    InvalidMidiClipBars,
    /// A Standard MIDI File could not be read.
    #[error(transparent)]
    MidiFile(#[from] float_media::MidiFileError),
    /// A MIDI file has no notes to place.
    #[error("the MIDI file contains no notes")]
    EmptyMidiFile,
    /// A MIDI file has more parts than one import may create tracks for.
    #[error("the MIDI file has more than 64 parts")]
    TooManyMidiParts,
    /// The file declares no tempo that could be adopted.
    #[error("the file declares no usable tempo")]
    NoImportTempo,
}

enum ActiveRecording {
    Audio {
        stream: Box<dyn AudioInputStream + Send>,
        stop: Arc<AtomicBool>,
        writer: JoinHandle<Result<OwnedRecordedAudio, RecordingError>>,
        temporary_path: PathBuf,
        monitor: AudioCaptureMonitor,
        waveform: Arc<Mutex<Waveform>>,
        start_sample: u64,
        track: TrackId,
    },
    Midi {
        _stream: Option<MidiInputStream>,
        injected: Option<Arc<InjectedMidiInput>>,
        writer: MidiRecordingWriter,
        live_monitor: float_engine::MidiLiveMonitor,
        monitor: MidiCaptureMonitor,
        start_sample: u64,
        track: TrackId,
    },
}

#[derive(Clone)]
enum PendingRecordingTake {
    RawAudio {
        temporary_path: PathBuf,
        start_sample: u64,
        track: TrackId,
        take: u32,
    },
    Audio {
        imported: Box<float_media::ImportedMedia>,
        batch: Batch,
        temporary_path: PathBuf,
    },
    Midi {
        batch: Batch,
        dropped: u64,
    },
}

#[derive(Default)]
struct RecordingController {
    status: RecordingStatus,
    active: Option<ActiveRecording>,
    transport_guard: Option<float_engine::RecordingGuard>,
    pending: Option<PendingRecordingTake>,
    recording_start_revision: Option<ProjectRevision>,
    take_number: u32,
    armed_midi: Option<ArmedMidiMonitor>,
    capture_clock_started: Option<Instant>,
    capture_clock_sample_rate: u32,
}

struct ArmedMidiMonitor {
    // Disconnect the producer before the monitor drains and releases held notes.
    _stream: MidiInputStream,
    _live: float_engine::MidiLiveMonitor,
    writer: MidiRecordingWriter,
    monitor: MidiCaptureMonitor,
    capture_gate: MidiCaptureGate,
}

/// Completion identity for a session-owned recording take.
#[derive(Clone, Debug, Serialize)]
pub struct RecordingSessionCommitView {
    /// Current recording state after the take was committed.
    #[serde(flatten)]
    pub status: RecordingStatus,
    /// Project revision captured when this recording session started.
    pub base_revision: u64,
    /// Project revision produced by the recording take.
    pub revision: u64,
    /// Exact history entry created by the recording take.
    pub history_entry_id: u64,
}

fn audio_input_device_id(input_source: Option<&str>) -> Option<String> {
    input_source
        .filter(|id| !id.starts_with("midir:") && !id.trim().is_empty())
        .map(str::to_owned)
}

fn same_armed_midi_connection(
    status: &RecordingStatus,
    has_connection: bool,
    track: Option<TrackId>,
    input_source: Option<&str>,
) -> bool {
    has_connection
        && input_source.is_some_and(|source| source.starts_with("midir:"))
        && status.armed_track == track
        && status.input_source.as_deref() == input_source
}

fn capture_clock_frames(controller: &RecordingController) -> Option<u64> {
    let started = controller.capture_clock_started?;
    let elapsed = Instant::now()
        .checked_duration_since(started)
        .unwrap_or(Duration::ZERO);
    let frames = elapsed
        .as_nanos()
        .saturating_mul(u128::from(controller.capture_clock_sample_rate))
        / 1_000_000_000;
    Some(frames.min(u128::from(u64::MAX)) as u64)
}

fn capture_start_timing(
    transport: &float_engine::TransportControl,
    requested_start: u64,
    count_in: u64,
) -> (u64, u64) {
    let position = transport.position();
    if count_in > 0 && position < requested_start {
        (requested_start, requested_start - position)
    } else if count_in > 0 || transport.is_playing() {
        (position, 0)
    } else {
        (requested_start, 0)
    }
}

struct RecordingCountInRollback<'a> {
    guard: &'a float_engine::RecordingGuard,
    transport: float_engine::TransportControl,
    position: u64,
    metronome: bool,
    playing: bool,
    armed: bool,
}

struct TemporaryRecordingFile(Option<PathBuf>);

impl TemporaryRecordingFile {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn transfer(&mut self) {
        self.0 = None;
    }
}

impl Drop for TemporaryRecordingFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for RecordingCountInRollback<'_> {
    fn drop(&mut self) {
        if self.armed {
            if !self.playing {
                self.guard.stop();
            }
            self.guard.seek(self.position);
            self.transport.set_metronome_enabled(self.metronome);
        }
    }
}

type PreviewAudioKey = (Uuid, float_tools::PreviewAudioTarget);
type PreviewAudioValue = (SampleRange, Vec<f32>);
type PreviewAudioCache = HashMap<PreviewAudioKey, PreviewAudioValue>;

/// Thin in-process façade shared by Tauri commands and headless integration tests.
#[derive(Clone)]
pub struct DesktopFacade {
    service: Arc<EngineServiceThread>,
    tool_api: Arc<ToolApi>,
    project_dir: PathBuf,
    /// Single-file `.floatproj` that explicit saves repack; `None` for directory projects.
    container: Option<PathBuf>,
    /// Serializes explicit saves so each packed container holds one committed save.
    save_lock: Arc<Mutex<()>>,
    /// Project revision of the last successful repack, so a save with nothing new to
    /// commit does not rewrite the whole container.
    packed_revision: Arc<Mutex<Option<(u64, String)>>>,
    app_version: String,
    load_notice: Option<String>,
    saved_state: Arc<Mutex<SavedState>>,
    /// Production-store content captured by the last successful container save (or open).
    saved_production_fingerprint: Arc<Mutex<Option<String>>>,
    backend: Arc<Mutex<BackendStatusView>>,
    recording: Arc<Mutex<RecordingController>>,
    recording_operation: Arc<Mutex<()>>,
    recording_settings_path: Option<PathBuf>,
    imports: Arc<ImportManager>,
    prior_history: Arc<Vec<PriorHistoryEntryView>>,
    prior_history_truncated: bool,
    preview_audio_cache: Arc<Mutex<PreviewAudioCache>>,
    sound_capture: Option<Arc<crate::sound_capture::SoundCaptureWorker>>,
    agent_sound_source: Option<(crate::plugin_catalog::PluginCatalogManager, PathBuf)>,
    /// Remembers committed request ids per client (idempotent retries; old retries are rejected).
    transport_toggles: Arc<Mutex<crate::transport_toggle::ToggleLedger<TransportStateView>>>,
    /// Unacknowledged native Space presses per editor instance; dies with this project session.
    native_toggle_queues:
        Arc<Mutex<HashMap<InstanceId, crate::transport_toggle::NativeToggleQueue>>>,
}

/// One instrument's atomic zone replacement, fenced to the revision it was planned against.
pub(crate) struct InstrumentZoneLoad<'a> {
    pub instance: float_core::InstanceId,
    pub assignments: &'a [(u32, PathBuf)],
    pub parameters: &'a [(String, f64)],
    pub clear_slots: &'a [u32],
    pub label: &'a str,
    pub expected_revision: ProjectRevision,
}

/// Authenticated import context and the project revision captured before decode begins.
pub(crate) struct ImportCommitFence {
    pub context: ApplyContext,
    pub expected_revision: Option<ProjectRevision>,
}

impl DesktopFacade {
    /// Returns the live output tap used by GUI, headless, and shared agent capture.
    pub fn output_tap(&self) -> float_engine::OutputTap {
        self.service.output_tap()
    }

    /// Directory of the currently open project (diagnostics/log destination).
    pub fn project_dir(&self) -> &std::path::Path {
        &self.project_dir
    }

    /// Single-file project this session saves into, if the project is one.
    pub fn container(&self) -> Option<&std::path::Path> {
        self.container.as_deref()
    }

    /// Path the user opened: the single-file project, or the project directory.
    pub fn document_path(&self) -> &std::path::Path {
        self.container.as_deref().unwrap_or(&self.project_dir)
    }

    /// Marks this session as editing the working copy of a single-file project.
    #[must_use]
    pub fn with_container(mut self, container: Option<PathBuf>) -> Self {
        self.container = container;
        self
    }

    /// Shares the application settings file used by GUI and automation writes.
    pub(crate) fn with_recording_settings_path(mut self, path: PathBuf) -> Self {
        self.recording_settings_path = Some(path);
        self
    }

    /// Returns true if there are unsaved changes.
    pub fn has_unsaved_changes(&self) -> Result<bool, DesktopError> {
        let snapshot = self.service.snapshot()?;
        let revision = snapshot.revision().get();
        let saved = self
            .saved_state
            .lock()
            .map_err(|_| DesktopError::StateLock)?;
        let core_unsaved = saved.view(revision).has_unsaved_changes;
        drop(saved);
        if self.container.is_none() {
            return Ok(core_unsaved);
        }
        let current = self
            .tool_api
            .production_store()
            .current_state_fingerprint()?;
        let saved = self
            .saved_production_fingerprint
            .lock()
            .map_err(|_| DesktopError::StateLock)?;
        Ok(core_unsaved || saved.as_ref() != Some(&current))
    }

    /// Requests cancellation; if the project commit has already begun, waits for it to finish.
    pub fn cancel_import(&self, job_id: &str) {
        self.imports.cancel(job_id);
    }

    /// Cancels every in-flight import and blocks until all workers have exited.
    ///
    /// Call this before tearing down the runtime or handing the project to another process.
    /// Relying on `Drop` is not sufficient: [`DesktopFacade`] is `Clone` and the event pump,
    /// autosave timer, and command handlers each hold a clone, so the shared
    /// [`ImportManager`] can easily outlive the runtime that owns the project directory. An
    /// import worker still writing proxies into a project another process has taken over is
    /// exactly the corruption the session guard exists to prevent.
    pub fn shutdown_imports(&self) {
        self.imports.shutdown();
    }

    /// Stops admitting imports before transferring project ownership.
    pub fn pause_imports_for_handoff(&self) {
        self.imports.pause_for_handoff();
    }

    /// Reopens import admission unless shutdown has started.
    pub fn resume_imports_after_handoff(&self) -> bool {
        self.imports.resume()
    }

    fn admit_inline_import(&self, label: &str) -> Result<InlineImportPermit, DesktopError> {
        let job_id = format!("inline-{}", Uuid::new_v4());
        let cancel = Arc::new(AtomicBool::new(false));
        if !self.imports.register_pending(
            job_id.clone(),
            label.to_owned(),
            cancel,
            Arc::new(AtomicBool::new(false)),
        ) {
            return Err(DesktopError::ImportsShuttingDown);
        }
        Ok(InlineImportPermit {
            manager: self.imports.clone(),
            job_id,
        })
    }

    /// Releases cached preview samples retained by shared façade clones.
    pub fn clear_preview_audio_cache(&self) -> Result<(), DesktopError> {
        self.preview_audio_cache
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .clear();
        Ok(())
    }

    /// Returns the number of imports still being tracked (test/diagnostic hook).
    pub fn active_import_count(&self) -> usize {
        self.imports.active_job_count()
    }

    /// Creates a façade over one resident Engine Service and shared Tool API.
    pub fn new(
        service: Arc<EngineServiceThread>,
        tool_api: Arc<ToolApi>,
        project_dir: PathBuf,
        app_version: impl Into<String>,
        load_notice: Option<String>,
        initial_saved_revision: Option<u64>,
        backend: Arc<Mutex<BackendStatusView>>,
    ) -> Self {
        let saved_production_fingerprint =
            tool_api.production_store().current_state_fingerprint().ok();
        // Snapshot the audit log once, at open time: everything appended later
        // belongs to this session and is already reported through `history`.
        let audit = float_persist::read_history_log(&project_dir);
        let prior_history = audit
            .records
            .iter()
            .rev()
            .map(|record| PriorHistoryEntryView {
                history_entry_id: record.entry_id,
                revision: record.revision,
                actor: match &record.actor {
                    float_persist::HistoryActorLog::User => "user".to_owned(),
                    float_persist::HistoryActorLog::Ai { .. } => "ai".to_owned(),
                },
                label: record.label.clone(),
                command_kinds: record.command_kinds.clone(),
                timestamp: record.timestamp,
            })
            .collect::<Vec<_>>();
        Self {
            service,
            tool_api,
            project_dir,
            container: None,
            save_lock: Arc::new(Mutex::new(())),
            packed_revision: Arc::new(Mutex::new(None)),
            app_version: app_version.into(),
            load_notice,
            saved_state: Arc::new(Mutex::new(SavedState {
                revision: initial_saved_revision,
                ..SavedState::default()
            })),
            saved_production_fingerprint: Arc::new(Mutex::new(saved_production_fingerprint)),
            backend,
            recording: Arc::new(Mutex::new(RecordingController::default())),
            recording_operation: Arc::new(Mutex::new(())),
            recording_settings_path: None,
            imports: Arc::new(ImportManager::new()),
            prior_history: Arc::new(prior_history),
            prior_history_truncated: audit.truncated,
            preview_audio_cache: Arc::new(Mutex::new(HashMap::new())),
            sound_capture: None,
            agent_sound_source: None,
            transport_toggles: Arc::new(Mutex::new(Default::default())),
            native_toggle_queues: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Audit entries recorded before this session opened the project.
    pub fn prior_history(&self) -> &[PriorHistoryEntryView] {
        &self.prior_history
    }

    /// Returns one immutable UI state snapshot.
    ///
    /// Atomicity: every project-derived field (revision, tracks, sends, markers,
    /// history, undo/redo) is built from a SINGLE `EngineSnapshot`, so the
    /// returned `revision` labels exactly the state returned. Previously this
    /// took independent snapshots per sub-view, which could straddle a commit
    /// and return a newer revision attached to older fields — making the
    /// frontend believe it was synced to a revision it had not fully applied.
    /// (transport/backend are runtime-only and intentionally live.)
    pub fn query_state(&self) -> Result<DesktopStateView, DesktopError> {
        let snapshot = self.service.snapshot()?;
        let overview: ProjectOverview = ToolApi::overview_from(&snapshot);
        let tracks = overview
            .tracks
            .iter()
            .map(|track| {
                ToolApi::track_detail_with_health_from(
                    &snapshot,
                    track.track_id,
                    &overview.plugin_health,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let history = ToolApi::history_from(&snapshot, 100).entries;
        let transport = self.transport_view(&snapshot);
        let backend = self
            .backend
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .clone();
        let media_issues = self.media_issues_for(snapshot.project());
        let recording = {
            let mut controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
            let audio_monitor = match &controller.active {
                Some(ActiveRecording::Audio { monitor, .. }) => Some(monitor.clone()),
                _ => None,
            };
            let midi_monitor = match &controller.active {
                Some(ActiveRecording::Midi { monitor, .. }) => Some(monitor.clone()),
                _ => None,
            };
            match (audio_monitor, midi_monitor) {
                (Some(monitor), _) => {
                    controller.status.input_level = monitor.input_level();
                    controller.status.dropped_samples = monitor.dropped_samples();
                }
                (_, Some(monitor)) => {
                    controller.status.received_note = monitor.received_note();
                    controller.status.dropped_samples = monitor.dropped_events();
                    controller.status.monitor_dropped_events = monitor.monitor_dropped_events();
                    controller.status.monitor_forward_failures = monitor.forward_failures();
                }
                (None, None) => {}
            }
            let mut status = controller.status.clone();
            if let Some(ActiveRecording::Audio {
                waveform,
                start_sample,
                ..
            }) = &controller.active
            {
                status.preview_start_sample = Some(*start_sample);
                if let Ok(wave) = waveform.lock() {
                    status.preview_frames = wave.frames;
                    status.preview_bin_frames = wave.bin_frames;
                    status.preview_peaks.clone_from(&wave.peaks);
                }
            } else if let Some(frames) = capture_clock_frames(&controller) {
                status.preview_frames = frames;
            }
            status
        };
        let tempo_bpm = overview
            .tempo_segments
            .first()
            .map_or(120.0, float_core::TempoSegment::bpm);
        let mut save_status = self
            .saved_state
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .view(overview.revision);
        if self.container.is_some() {
            let current = self
                .tool_api
                .production_store()
                .current_state_fingerprint()?;
            let saved = self
                .saved_production_fingerprint
                .lock()
                .map_err(|_| DesktopError::StateLock)?;
            save_status.has_unsaved_changes |= saved.as_ref() != Some(&current);
        }
        Ok(DesktopStateView {
            project_id: snapshot.project().meta().project_id(),
            project_path: self.document_path().to_path_buf(),
            load_notice: if snapshot.instrument_conflicts().is_empty() {
                self.load_notice.clone()
            } else {
                let warning = format!(
                    "{} track(s) contain multiple instruments; remove or replace an instrument to repair the chain.",
                    snapshot.instrument_conflicts().len()
                );
                Some(
                    self.load_notice
                        .as_ref()
                        .map_or_else(|| warning.clone(), |notice| format!("{notice}\n{warning}")),
                )
            },
            revision: overview.revision,
            has_unsaved_changes: save_status.has_unsaved_changes,
            plugin_state_capture_deferred: save_status.plugin_state_capture_deferred,
            plugin_state_capture_incomplete: save_status.plugin_state_capture_incomplete,
            save_status_sequence: save_status.save_status_sequence,
            sample_rate: overview.sample_rate,
            tempo_bpm,
            tempo_changes: overview.tempo_segments,
            meter_segments: overview.meter_segments,
            tracks,
            track_groups: snapshot.project().track_groups().to_vec(),
            sends: snapshot.project().mixer().sends().to_vec(),
            markers: snapshot.project().markers().to_vec(),
            harmony: snapshot.project().harmony().clone(),
            history,
            redo_history: ToolApi::redo_history_from(&snapshot),
            prior_history: Arc::clone(&self.prior_history),
            prior_history_truncated: self.prior_history_truncated,
            can_undo: snapshot.can_undo(),
            can_redo: snapshot.can_redo(),
            transport,
            backend,
            media_issues,
            recording,
        })
    }

    /// Returns live plug-in bus layouts joined with the committed track chains.
    ///
    /// The Service request captures both sources on its own thread, so a returned
    /// revision cannot pair an older project chain with a newer graph descriptor.
    pub fn query_plugin_bus_layouts(&self) -> Result<Vec<PluginBusLayoutView>, DesktopError> {
        let snapshot = self.service.query_plugin_bus_layouts()?;
        Ok(plugin_bus_layout_views(&snapshot))
    }

    /// Captures the small immutable project projection needed by the transport event stream.
    /// Refresh it after a committed revision, not on every transport tick.
    pub(crate) fn ui_event_projection(&self) -> Result<UiEventProjection, DesktopError> {
        let snapshot = self.service.snapshot()?;
        Ok(UiEventProjection {
            project: snapshot.project().clone(),
            revision: snapshot.revision().get(),
        })
    }

    pub(crate) fn query_ui_save_status(
        &self,
        projection: &UiEventProjection,
    ) -> Result<SaveStatusView, DesktopError> {
        Ok(self
            .saved_state
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .view(projection.revision))
    }

    /// Reads live transport atomics and converts them using a cached project projection.
    pub(crate) fn query_ui_transport(&self, projection: &UiEventProjection) -> TransportView {
        self.transport_view_for_project(&projection.project)
    }

    /// Returns the narrow runtime plug-in health view used by the UI event pump.
    pub fn query_ui_plugin_health(
        &self,
    ) -> Result<Vec<float_tools::PluginHealthView>, DesktopError> {
        let health = self.service.query_plugin_health()?;
        Ok(ToolApi::plugin_health_views(&health))
    }

    /// Lists audio and MIDI input sources for track-header selectors.
    pub fn recording_inputs(&self) -> Result<Vec<InputDeviceInfo>, DesktopError> {
        available_recording_inputs()
    }

    /// Changes transient arm/input/count-in state without creating Command history.
    pub fn arm_recording(
        &self,
        track: Option<TrackId>,
        input_source: Option<String>,
        count_in_bars: u8,
    ) -> Result<RecordingStatus, DesktopError> {
        self.arm_recording_with_channels(track, input_source, count_in_bars, 1)
    }

    /// Arms audio capture with an explicit mono or stereo input channel count.
    /// Legacy clients that omit the channel count retain mono capture.
    pub fn arm_recording_with_channels(
        &self,
        track: Option<TrackId>,
        input_source: Option<String>,
        count_in_bars: u8,
        capture_channels: u16,
    ) -> Result<RecordingStatus, DesktopError> {
        if !matches!(capture_channels, 1 | 2) {
            return Err(RecordingError::InvalidConfiguration(
                "audio capture channels must be mono or stereo",
            )
            .into());
        }
        let _operation = self
            .recording_operation
            .lock()
            .map_err(|_| DesktopError::StateLock)?;
        if count_in_bars > 2 {
            return Err(
                RecordingError::InvalidConfiguration("count-in must be 0, 1, or 2 bars").into(),
            );
        }
        if let Some(id) = track {
            let snapshot = self.service.snapshot()?;
            let candidate = snapshot
                .project()
                .tracks()
                .iter()
                .find(|item| item.id() == id)
                .ok_or(RecordingError::InvalidConfiguration(
                    "armed track does not exist",
                ))?;
            if !matches!(candidate.kind(), TrackKind::Audio | TrackKind::Midi) {
                return Err(RecordingError::InvalidConfiguration(
                    "only audio and MIDI tracks can be armed",
                )
                .into());
            }
        }
        let mut controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
        if controller.active.is_some() {
            return Err(RecordingError::InvalidConfiguration(
                "cannot change arm state while recording",
            )
            .into());
        }
        let reuse_armed_midi = same_armed_midi_connection(
            &controller.status,
            controller.armed_midi.is_some(),
            track,
            input_source.as_deref(),
        );
        let mut replacement_monitor = None;
        if !reuse_armed_midi
            && let (Some(track), Some(index)) = (
                track,
                input_source
                    .as_deref()
                    .and_then(|source| source.strip_prefix("midir:"))
                    .and_then(|index| index.parse::<usize>().ok()),
            )
        {
            let snapshot = self.service.snapshot()?;
            if snapshot
                .project()
                .tracks()
                .iter()
                .any(|item| item.id() == track && item.kind() == TrackKind::Midi)
            {
                replacement_monitor = Some(self.create_armed_midi_monitor(
                    track,
                    index,
                    snapshot.project().meta().sample_rate(),
                )?);
            }
        }
        if !reuse_armed_midi {
            controller.armed_midi = replacement_monitor;
        }
        controller.status.armed_track = track;
        controller.status.input_source = input_source;
        controller.status.count_in_bars = count_in_bars;
        controller.status.capture_channels = capture_channels;
        Ok(controller.status.clone())
    }

    fn midi_live_monitor(
        &self,
        sink: &mut float_engine::MidiInputSink,
        track: TrackId,
        timestamp_start: Option<(u32, Instant)>,
    ) -> Result<float_engine::MidiLiveMonitor, DesktopError> {
        let monitor_service = Arc::clone(&self.service);
        let forward = move |message| {
            let Some(event) = midi_channel_event(track, message) else {
                return float_engine::MidiMonitorForwardResult::Accepted;
            };
            match monitor_service.send_event(
                1,
                float_engine::BlockEvent {
                    sample_offset: 0,
                    event,
                },
            ) {
                Ok(()) => float_engine::MidiMonitorForwardResult::Accepted,
                Err(float_engine::EngineServiceThreadError::Disconnected) => {
                    float_engine::MidiMonitorForwardResult::Unavailable
                }
                Err(_) => {
                    let _ = monitor_service.release_live_midi(track);
                    float_engine::MidiMonitorForwardResult::Unavailable
                }
            }
        };
        let monitor = match timestamp_start {
            Some((sample_rate, started)) => {
                sink.live_monitor_fallible_at_sample_time(sample_rate, started, forward)
            }
            None => sink.live_monitor_fallible(forward),
        };
        monitor.map_err(DesktopError::from)
    }

    fn create_armed_midi_monitor(
        &self,
        track: TrackId,
        index: usize,
        sample_rate: u32,
    ) -> Result<ArmedMidiMonitor, DesktopError> {
        let (mut sink, writer) = MidiRecordingWriter::create(65_536)?;
        sink.set_capture_enabled(false);
        let capture_gate = sink.capture_gate();
        let monitor = sink.monitor();
        let live = self.midi_live_monitor(&mut sink, track, None)?;
        let stream = float_engine::open_midi_input(index, sample_rate, sink)?;
        Ok(ArmedMidiMonitor {
            _stream: stream,
            _live: live,
            writer,
            monitor,
            capture_gate,
        })
    }

    fn restore_armed_midi_monitor(&self) -> Result<(), DesktopError> {
        let (track, index) = {
            let controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
            if controller.armed_midi.is_some() {
                return Ok(());
            }
            let Some(track) = controller.status.armed_track else {
                return Ok(());
            };
            let Some(index) = controller
                .status
                .input_source
                .as_deref()
                .and_then(|source| source.strip_prefix("midir:"))
                .and_then(|index| index.parse::<usize>().ok())
            else {
                return Ok(());
            };
            (track, index)
        };
        let snapshot = self.service.snapshot()?;
        if !snapshot
            .project()
            .tracks()
            .iter()
            .any(|item| item.id() == track && item.kind() == TrackKind::Midi)
        {
            return Ok(());
        }
        let monitor =
            self.create_armed_midi_monitor(track, index, snapshot.project().meta().sample_rate())?;
        self.recording
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .armed_midi = Some(monitor);
        Ok(())
    }

    /// Temporarily overrides an active lane during a pointer gesture; ending resumes it.
    pub fn preview_automation_value(
        &self,
        target: float_core::AutomationTarget,
        value: f64,
        end: bool,
    ) -> Result<(), DesktopError> {
        if self.service.preview_automation_value(target, value, end)? {
            Ok(())
        } else {
            Err(DesktopError::AutomationPreviewRefused)
        }
    }

    /// Starts capture at the exact current transport sample.
    pub fn start_recording(&self) -> Result<RecordingStatus, DesktopError> {
        self.start_recording_with_revision(None)
    }

    /// Starts capture only if the project still matches the caller's authorized revision.
    pub(crate) fn start_recording_at_revision(
        &self,
        expected_revision: u64,
    ) -> Result<RecordingStatus, DesktopError> {
        self.start_recording_with_revision(Some(ProjectRevision::new(expected_revision)))
    }

    fn start_recording_with_revision(
        &self,
        expected_revision: Option<ProjectRevision>,
    ) -> Result<RecordingStatus, DesktopError> {
        let _operation = self
            .recording_operation
            .lock()
            .map_err(|_| DesktopError::StateLock)?;
        {
            let controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
            if controller.active.is_some() || controller.pending.is_some() {
                return Err(RecordingError::InvalidConfiguration(
                    "a recording or retryable take is already active",
                )
                .into());
            }
        }
        let transport_guard = self.service.transport().begin_recording().ok_or(
            RecordingError::InvalidConfiguration(
                "plug-in state capture or project handoff is in progress; retry recording afterward",
            ),
        )?;
        let snapshot = self.service.snapshot()?;
        if expected_revision.is_some_and(|expected| snapshot.revision() != expected) {
            return Err(RecordingError::InvalidConfiguration(
                "the project changed after recording was authorized; inspect again before starting",
            )
            .into());
        }
        let mut controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
        let track = controller
            .status
            .armed_track
            .ok_or(RecordingError::InvalidConfiguration(
                "arm an audio or MIDI track first",
            ))?;
        let kind = snapshot
            .project()
            .tracks()
            .iter()
            .find(|item| item.id() == track)
            .map(float_core::Track::kind)
            .ok_or(RecordingError::InvalidConfiguration(
                "armed track does not exist",
            ))?;
        if kind == TrackKind::Audio && !transport_guard.reserve_linear_audio() {
            return Err(RecordingError::InvalidConfiguration(
                "transport is seeking; retry audio recording after the seek",
            )
            .into());
        }
        let session_id = Uuid::new_v4().to_string();
        controller.status.recording_error = None;
        controller.status.partial_file = None;
        controller.status.capture_gaps.clear();
        let start_sample = self.service.transport().position();
        let record_start_sample;
        let count_in = float_engine::count_in_samples_at(
            snapshot.project().meta().tempo_map(),
            snapshot.project().meta().meter_map(),
            start_sample,
            controller.status.count_in_bars,
        )?;
        let mut count_in_rollback = None;
        if count_in != 0 {
            let transport = self.service.transport();
            let previous_position = transport.position();
            let previous_metronome = transport.is_metronome_enabled();
            count_in_rollback = Some(RecordingCountInRollback {
                guard: &transport_guard,
                transport: transport.clone(),
                position: previous_position,
                metronome: previous_metronome,
                playing: transport.is_playing(),
                armed: true,
            });
            transport.set_metronome_enabled(true);
            transport_guard.seek(start_sample.saturating_sub(count_in));
            if !transport_guard.play() {
                transport_guard.seek(previous_position);
                transport.set_metronome_enabled(previous_metronome);
                return Err(RecordingError::InvalidConfiguration(
                    "plug-in state is being saved; retry recording after saving finishes",
                )
                .into());
            }
        }
        let remaining_count_in;
        match kind {
            TrackKind::Audio => {
                let sample_rate = snapshot.project().meta().sample_rate();
                let block_size = crate::settings::recording_input_period(
                    self.recording_settings_path.as_deref(),
                    controller.status.input_source.as_deref(),
                );
                let path = self
                    .project_dir
                    .join("media")
                    .join(format!("recording-{}.tmp.wav", Uuid::new_v4()));
                let mut temporary_file = TemporaryRecordingFile::new(path.clone());
                std::fs::create_dir_all(path.parent().ok_or(
                    RecordingError::InvalidConfiguration("recording path has no parent"),
                )?)
                .map_err(|_| {
                    RecordingError::InvalidConfiguration("could not create recording directory")
                })?;
                let stream_epoch =
                    u64::from_le_bytes(Uuid::new_v4().as_bytes()[..8].try_into().unwrap_or([1; 8]))
                        .max(1);
                let capture_channels = controller.status.capture_channels.max(1);
                let mut initial_metadata =
                    float_engine::CaptureBlockMetadata::legacy(0, 1, capture_channels);
                initial_metadata.session_id = session_id.clone();
                initial_metadata.stream_epoch = stream_epoch;
                initial_metadata.device_config_revision = 1;
                let (sink, mut writer) = AudioRecordingWriter::create_owned(
                    &path,
                    sample_rate,
                    capture_channels,
                    sample_rate as usize * 10,
                    session_id.clone(),
                    &initial_metadata,
                )?;
                let monitor = sink.monitor();
                let mut backend = CpalBackend::new();
                let request = InputStreamRequest {
                    device_id: audio_input_device_id(controller.status.input_source.as_deref()),
                    sample_rate,
                    channels: capture_channels,
                    block_size,
                };
                let capture_gate = AudioCaptureGate::new();
                let callback =
                    sink.into_owned_capture_gated_callback(initial_metadata, capture_gate.clone());
                let stream: Box<dyn AudioInputStream + Send> = match controller
                    .status
                    .input_source
                    .as_deref()
                    .and_then(|source| source.strip_prefix("file:"))
                {
                    Some(path) => Box::new(
                        open_file_input_with_metadata(Path::new(path), request, callback)
                            .map_err(RecordingError::from)?,
                    ),
                    None => Box::new(
                        backend
                            .open_input_with_metadata(request, callback)
                            .map_err(RecordingError::from)?,
                    ),
                };
                let waveform = Arc::new(Mutex::new(Waveform::new()));
                let published = Arc::clone(&waveform);
                let mut envelope = Waveform::new();
                let transport = self.service.transport();
                (record_start_sample, remaining_count_in) =
                    capture_start_timing(&transport, start_sample, count_in);
                // Start accompaniment only after device open. The reservation
                // excludes state capture and project handoff during this step.
                if count_in == 0 && !transport.is_playing() {
                    count_in_rollback = Some(RecordingCountInRollback {
                        guard: &transport_guard,
                        transport: transport.clone(),
                        position: transport.position(),
                        metronome: transport.is_metronome_enabled(),
                        playing: false,
                        armed: true,
                    });
                    if !transport_guard.play() {
                        return Err(RecordingError::InvalidConfiguration(
                            "transport unavailable for recording",
                        )
                        .into());
                    }
                }
                // Open can take time, but start may invoke the first callback
                // synchronously, so establish the gate between open and start.
                capture_gate.arm(remaining_count_in);
                stream.start().map_err(RecordingError::from)?;
                // From here on input may already have arrived. Even a worker
                // spawn failure must not unlink a potentially recoverable file.
                temporary_file.transfer();
                let stop = Arc::new(AtomicBool::new(false));
                let worker_stop = Arc::clone(&stop);
                let worker = std::thread::Builder::new()
                    .name("float-recording-writer".to_owned())
                    .spawn(move || {
                        let mut drain_error = None;
                        while !worker_stop.load(Ordering::Acquire) {
                            if let Err(error) = writer.drain_with_observer(|frame| envelope.push(frame)) {
                                drain_error = Some(error);
                                break;
                            }
                            // A UI read must never hold up disk draining.
                            if let Ok(mut view) = published.try_lock()
                                && view.frames != envelope.frames
                            {
                                view.frames = envelope.frames;
                                view.bin_frames = envelope.bin_frames;
                                view.peaks.clone_from(&envelope.peaks);
                            }
                            std::thread::sleep(std::time::Duration::from_millis(4));
                        }
                        let owned = writer.finish_owned();
                        if let Some(error) = drain_error {
                            return Err(error);
                        }
                        let owned = owned?;
                        let metadata_path = owned.recording.path.with_extension("capture.json");
                        let envelope = serde_json::json!({
                            "transport_epoch_available": false,
                            "presentation_map_available": false,
                            "gap_metadata_quality": "unavailable_when_callback_metadata_was_not_retained",
                            "recording": {
                                "frames": owned.recording.frames,
                                "channels": owned.recording.channels,
                                "dropped_samples": owned.recording.dropped_samples,
                            },
                            "metadata": &owned.metadata,
                            "gaps": &owned.gaps,
                            "capture_origin_frame": owned.capture_origin_frame,
                        });
                        std::fs::write(
                            metadata_path,
                            serde_json::to_vec_pretty(&envelope).map_err(|_| {
                                RecordingError::InvalidConfiguration(
                                    "could not serialize capture metadata",
                                )
                            })?,
                        )
                        .map_err(|_| {
                            RecordingError::InvalidConfiguration(
                                "could not persist capture metadata",
                            )
                        })?;
                        Ok(owned)
                    })
                    .map_err(|_| {
                        RecordingError::InvalidConfiguration("could not start disk writer")
                    })?;
                controller.active = Some(ActiveRecording::Audio {
                    stream,
                    stop,
                    writer: worker,
                    temporary_path: path,
                    monitor,
                    waveform,
                    start_sample: record_start_sample,
                    track,
                });
            }
            TrackKind::Midi => {
                let sample_rate = snapshot.project().meta().sample_rate();
                if let Some(armed) = controller.armed_midi.take() {
                    (record_start_sample, remaining_count_in) =
                        capture_start_timing(&self.service.transport(), start_sample, count_in);
                    armed
                        .capture_gate
                        .arm(armed._stream.elapsed_samples(), remaining_count_in);
                    controller.active = Some(ActiveRecording::Midi {
                        _stream: Some(armed._stream),
                        injected: None,
                        writer: armed.writer,
                        live_monitor: armed._live,
                        monitor: armed.monitor,
                        start_sample: record_start_sample,
                        track,
                    });
                } else {
                    let (mut sink, writer) = MidiRecordingWriter::create(65_536)?;
                    let capture_gate = sink.capture_gate();
                    sink.set_capture_enabled(false);
                    let injected_source =
                        controller.status.input_source.as_deref() == Some("midi-inject");
                    let monitor = sink.monitor();
                    let (stream, injected, live_monitor) = if injected_source {
                        (record_start_sample, remaining_count_in) =
                            capture_start_timing(&self.service.transport(), start_sample, count_in);
                        let start_delay = Duration::from_secs_f64(
                            remaining_count_in as f64 / f64::from(sample_rate.max(1)),
                        );
                        let timestamp_start = Instant::now()
                            .checked_add(start_delay)
                            .unwrap_or_else(Instant::now);
                        let live_monitor = self.midi_live_monitor(
                            &mut sink,
                            track,
                            Some((sample_rate, timestamp_start)),
                        )?;
                        // Injected offsets are already take-relative; count-in
                        // affects monitoring time, not the retained clip offset.
                        capture_gate.arm(0, 0);
                        (
                            None,
                            Some(Arc::new(InjectedMidiInput::new(sink, sample_rate))),
                            live_monitor,
                        )
                    } else {
                        let index = controller
                            .status
                            .input_source
                            .as_deref()
                            .and_then(|id| id.strip_prefix("midir:"))
                            .and_then(|value| value.parse().ok())
                            .unwrap_or(0);
                        let live_monitor = self.midi_live_monitor(&mut sink, track, None)?;
                        let stream = float_engine::open_midi_input(index, sample_rate, sink)?;
                        (record_start_sample, remaining_count_in) =
                            capture_start_timing(&self.service.transport(), start_sample, count_in);
                        let origin = stream.elapsed_samples();
                        capture_gate.arm(origin, remaining_count_in);
                        (Some(stream), None, live_monitor)
                    };
                    controller.active = Some(ActiveRecording::Midi {
                        _stream: stream,
                        injected,
                        writer,
                        live_monitor,
                        monitor,
                        start_sample: record_start_sample,
                        track,
                    });
                }
            }
            _ => {
                return Err(RecordingError::InvalidConfiguration(
                    "only audio and MIDI tracks can record",
                )
                .into());
            }
        }
        controller.armed_midi = None;
        controller.capture_clock_started = Some(
            Instant::now()
                + Duration::from_secs_f64(
                    remaining_count_in as f64
                        / f64::from(snapshot.project().meta().sample_rate().max(1)),
                ),
        );
        controller.capture_clock_sample_rate = snapshot.project().meta().sample_rate();
        controller.status.dropped_samples = match controller.active.as_ref() {
            Some(ActiveRecording::Audio { monitor, .. }) => monitor.dropped_samples(),
            Some(ActiveRecording::Midi { monitor, .. }) => monitor.dropped_events(),
            None => 0,
        };
        let (monitor_dropped, monitor_failures) = match controller.active.as_ref() {
            Some(ActiveRecording::Midi { monitor, .. }) => {
                (monitor.monitor_dropped_events(), monitor.forward_failures())
            }
            _ => (0, 0),
        };
        controller.status.monitor_dropped_events = monitor_dropped;
        controller.status.monitor_forward_failures = monitor_failures;
        controller.status.recording = true;
        controller.status.recording_session_id = Some(session_id);
        controller.recording_start_revision =
            Some(expected_revision.unwrap_or(snapshot.revision()));
        if let Some(rollback) = &mut count_in_rollback {
            rollback.armed = false;
        }
        drop(count_in_rollback);
        controller.transport_guard = Some(transport_guard);
        controller.status.preview_frames = 0;
        Ok(controller.status.clone())
    }

    /// Injects automation MIDI only while the active recording selected `midi-inject`.
    pub fn inject_midi(&self, events: Vec<InjectedMidiEvent>) -> Result<usize, DesktopError> {
        self.inject_midi_into(None, events)
    }

    /// Injects MIDI only while `recording_session_id` still owns the active take.
    pub fn inject_midi_for_session(
        &self,
        recording_session_id: &str,
        events: Vec<InjectedMidiEvent>,
    ) -> Result<usize, DesktopError> {
        self.inject_midi_into(Some(recording_session_id), events)
    }

    fn inject_midi_into(
        &self,
        recording_session_id: Option<&str>,
        events: Vec<InjectedMidiEvent>,
    ) -> Result<usize, DesktopError> {
        let controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
        if let Some(session) = recording_session_id
            && controller.status.recording_session_id.as_deref() != Some(session)
        {
            return Err(RecordingError::InvalidConfiguration(
                "recording session id does not own the current take",
            )
            .into());
        }
        let injected = controller
            .active
            .as_ref()
            .and_then(|active| match active {
                ActiveRecording::Midi { injected, .. } => injected.clone(),
                ActiveRecording::Audio { .. } => None,
            })
            .ok_or(RecordingError::InvalidConfiguration(
                "recording is not using midi-inject input",
            ))?;
        drop(controller);
        Ok(injected.inject(&events)?)
    }

    /// Stops capture and commits the resulting clip as one undoable Command batch.
    pub fn stop_recording(&self) -> Result<RecordingStatus, DesktopError> {
        self.stop_recording_with_context(user_context(PermissionLevel::ExecuteSafe, false))
    }

    /// Stops capture and commits with the caller's authenticated execution context.
    pub fn stop_recording_with_context(
        &self,
        context: ApplyContext,
    ) -> Result<RecordingStatus, DesktopError> {
        let _operation = self
            .recording_operation
            .lock()
            .map_err(|_| DesktopError::StateLock)?;
        self.stop_recording_locked(context, None)
            .map(|(status, _)| status)
    }

    /// Stops capture only when `recording_session_id` still owns the active or retryable take.
    pub fn stop_recording_session_with_context(
        &self,
        recording_session_id: &str,
        context: ApplyContext,
    ) -> Result<RecordingSessionCommitView, DesktopError> {
        let _operation = self
            .recording_operation
            .lock()
            .map_err(|_| DesktopError::StateLock)?;
        let expected_revision = {
            let controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
            if controller.status.recording_session_id.as_deref() != Some(recording_session_id)
                || (controller.active.is_none() && controller.pending.is_none())
            {
                return Err(RecordingError::InvalidConfiguration(
                    "recording session id does not own the current take",
                )
                .into());
            }
            controller
                .recording_start_revision
                .ok_or(RecordingError::InvalidConfiguration(
                    "recording session has no authorized start revision",
                ))?
        };
        let (status, commit) = self.stop_recording_locked(context, Some(expected_revision))?;
        Ok(RecordingSessionCommitView {
            status,
            base_revision: expected_revision.get(),
            revision: commit.revision,
            history_entry_id: commit.history_entry_id.get(),
        })
    }

    fn stop_recording_locked(
        &self,
        context: ApplyContext,
        expected_revision: Option<ProjectRevision>,
    ) -> Result<(RecordingStatus, CommitView), DesktopError> {
        if self
            .recording
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .pending
            .is_some()
        {
            self.restore_armed_midi_monitor()?;
            return self.commit_pending_recording_take(context, expected_revision);
        }
        // Obtain the immutable project before removing the only recoverable capture
        // owner. A failed Service query must leave the recording active.
        let snapshot = self.service.snapshot()?;
        let mut active = {
            let mut controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
            controller
                .active
                .take()
                .ok_or(RecordingError::InvalidConfiguration(
                    "recording is not active",
                ))?
        };
        // A backend stop failure may mean capture is still live. Restore the complete
        // owner so the caller can retry instead of stranding the stream and writer.
        if let ActiveRecording::Audio { stream, .. } = &mut active
            && let Err(error) = stream.stop()
        {
            self.recording
                .lock()
                .map_err(|_| DesktopError::StateLock)?
                .active = Some(active);
            return Err(RecordingError::from(error).into());
        }
        let take = {
            let mut controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
            if matches!(&active, ActiveRecording::Audio { .. })
                && let Some(guard) = &controller.transport_guard
            {
                guard.stop();
            }
            controller.take_number = controller.take_number.saturating_add(1);
            controller.take_number
        };
        match active {
            ActiveRecording::Audio {
                mut stream,
                stop,
                writer,
                temporary_path,
                monitor,
                start_sample,
                track,
                ..
            } => {
                if let Some(kind) = stream
                    .poll_events()
                    .into_iter()
                    .find_map(|event| match event {
                        float_engine::BackendEvent::StreamError { kind, .. } => Some(kind),
                        _ => None,
                    })
                {
                    monitor.mark_stream_error(kind);
                }
                stop.store(true, Ordering::Release);
                let writer_result = writer.join();
                let mut controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
                controller.status.dropped_samples = monitor.dropped_samples();
                if let Some(frames) = capture_clock_frames(&controller) {
                    controller.status.preview_frames = frames;
                }
                controller.status.recording = false;
                controller.capture_clock_started = None;
                controller.transport_guard = None;
                match writer_result {
                    Ok(Ok(owned)) => {
                        controller.status.preview_frames = owned.recording.frames;
                        controller.status.capture_gaps = owned.gaps;
                        controller.pending = Some(PendingRecordingTake::RawAudio {
                            temporary_path,
                            start_sample,
                            track,
                            take,
                        });
                    }
                    Ok(Err(error)) => {
                        controller.pending = None;
                        controller.status.recording_error = Some(error.to_string());
                        controller.status.partial_file = Some(temporary_path.display().to_string());
                        if let Ok(bytes) =
                            std::fs::read(temporary_path.with_extension("capture.json"))
                            && let Ok(evidence) =
                                serde_json::from_slice::<serde_json::Value>(&bytes)
                            && let Ok(gaps) = serde_json::from_value(evidence["gaps"].clone())
                        {
                            controller.status.capture_gaps = gaps;
                        }
                        drop(controller);
                        return Err(error.into());
                    }
                    Err(_) => {
                        controller.pending = None;
                        controller.status.recording_error = Some("disk writer panicked".to_owned());
                        controller.status.partial_file = Some(temporary_path.display().to_string());
                        drop(controller);
                        return Err(RecordingError::InvalidConfiguration(
                            "disk writer panicked; the temporary take was preserved",
                        )
                        .into());
                    }
                }
            }
            ActiveRecording::Midi {
                _stream,
                injected,
                writer,
                live_monitor,
                monitor,
                start_sample,
                track,
            } => {
                // Freeze take-relative time before disconnecting and joining the
                // monitoring workers. Their cleanup time is not recorded music.
                // The existing clock excludes the remaining count-in prefix.
                let capture_stop_frames = {
                    let controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
                    capture_clock_frames(&controller).unwrap_or(0)
                };
                drop(_stream);
                drop(injected);
                drop(live_monitor);
                {
                    let mut controller =
                        self.recording.lock().map_err(|_| DesktopError::StateLock)?;
                    controller.transport_guard = None;
                    controller.status.monitor_dropped_events = monitor.monitor_dropped_events();
                    controller.status.monitor_forward_failures = monitor.forward_failures();
                }
                let finalized = writer.finish().and_then(|(events, dropped)| {
                    let stop_offset = self
                        .service
                        .transport()
                        .position()
                        .saturating_sub(start_sample)
                        // Keep transport and explicit injection offsets as lower
                        // bounds; an idle transport must not shorten held notes.
                        .max(capture_stop_frames)
                        .max(
                            events
                                .last()
                                .map_or(1, |event| event.sample_offset.saturating_add(1)),
                        );
                    float_engine::recorded_midi_content(
                        &events,
                        start_sample,
                        stop_offset,
                        snapshot.project().meta().tempo_map(),
                    )
                    .map(|(placement, content)| (placement, content, dropped))
                });
                let (placement, content, dropped) = match finalized {
                    Ok(recording) => recording,
                    Err(error) => {
                        // Finalization failures must still release the capture owner and
                        // restore an armed hardware monitor before returning.
                        let _ = self.restore_armed_midi_monitor();
                        let mut controller =
                            self.recording.lock().map_err(|_| DesktopError::StateLock)?;
                        if let Some(frames) = capture_clock_frames(&controller) {
                            controller.status.preview_frames = frames;
                        }
                        controller.status.recording = false;
                        controller.capture_clock_started = None;
                        controller.transport_guard = None;
                        return Err(error.into());
                    }
                };
                let len = content.local_len;
                let batch = Batch::new(
                    format!("Record MIDI {take}"),
                    vec![Command::AddClip(AddClip {
                        track,
                        clip: ClipId::from_uuid(Uuid::new_v4()),
                        placement: ClipPlacement::Musical { start: placement },
                        extent: ClipExtent::Musical { len },
                        content: ClipContent::Midi(content),
                    })],
                );
                self.recording
                    .lock()
                    .map_err(|_| DesktopError::StateLock)?
                    .pending = Some(PendingRecordingTake::Midi { batch, dropped });
            }
        }
        let restore_monitor = self.restore_armed_midi_monitor();
        {
            let mut controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
            if let Some(frames) = capture_clock_frames(&controller) {
                controller.status.preview_frames = frames;
            }
            controller.status.recording = false;
            controller.capture_clock_started = None;
            controller.transport_guard = None;
        }
        restore_monitor?;
        self.commit_pending_recording_take(context, expected_revision)
    }

    fn commit_pending_recording_take(
        &self,
        context: ApplyContext,
        expected_revision: Option<ProjectRevision>,
    ) -> Result<(RecordingStatus, CommitView), DesktopError> {
        let _import_permit = self.admit_inline_import("Record take")?;
        let mut pending = self
            .recording
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .pending
            .clone()
            .ok_or(RecordingError::InvalidConfiguration(
                "there is no finalized recording take to retry",
            ))?;
        if let PendingRecordingTake::RawAudio {
            temporary_path,
            start_sample,
            track,
            take,
        } = &pending
        {
            let snapshot = self.service.snapshot()?;
            let importer =
                MediaImportService::new(&self.project_dir, snapshot.project().meta().sample_rate());
            let media_id = MediaId::from_uuid(Uuid::new_v4());
            let imported = importer.import_wav(temporary_path, media_id)?;
            let clip_id = ClipId::from_uuid(Uuid::new_v4());
            let raw_sidecar = temporary_path.with_extension("capture.json");
            let mut evidence: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&raw_sidecar).map_err(|_| {
                    RecordingError::InvalidConfiguration("capture metadata sidecar is missing")
                })?)
                .map_err(|_| {
                    RecordingError::InvalidConfiguration("capture metadata sidecar is invalid")
                })?;
            evidence["media_asset"] = serde_json::json!({
                "media_id": media_id,
                "content_hash": imported.asset().hash(),
                "clip_id": clip_id,
                "track_id": track,
                "take_number": take,
                "session_id": self.recording.lock().map_err(|_| DesktopError::StateLock)?.status.recording_session_id.clone(),
            });
            let durable_sidecar = self
                .project_dir
                .join("media")
                .join("capture-evidence")
                .join(format!("{}.json", media_id.as_uuid()));
            std::fs::create_dir_all(durable_sidecar.parent().ok_or(
                RecordingError::InvalidConfiguration("capture sidecar has no parent"),
            )?)
            .map_err(|_| {
                RecordingError::InvalidConfiguration("could not create capture evidence directory")
            })?;
            std::fs::write(
                &durable_sidecar,
                serde_json::to_vec_pretty(&evidence).map_err(|_| {
                    RecordingError::InvalidConfiguration("could not encode capture evidence")
                })?,
            )
            .map_err(|_| {
                RecordingError::InvalidConfiguration("could not persist capture evidence")
            })?;
            let len = i64::try_from(imported.buffer().frames())
                .map_err(|_| RecordingError::InvalidConfiguration("recording is too long"))?;
            let batch = Batch::new(
                format!("Record Audio {take}"),
                vec![
                    Command::AddMediaAsset(AddMediaAsset {
                        asset: imported.asset().clone(),
                    }),
                    Command::AddClip(AddClip {
                        track: *track,
                        clip: clip_id,
                        placement: ClipPlacement::Absolute {
                            start: SampleTime::new(i64::try_from(*start_sample).map_err(|_| {
                                RecordingError::InvalidConfiguration("start is too large")
                            })?)
                            .map_err(|_| RecordingError::InvalidConfiguration("invalid start"))?,
                        },
                        extent: ClipExtent::Samples { len },
                        content: ClipContent::Audio(AudioClipContent::new(
                            media_id,
                            SampleTime::ZERO,
                            len,
                            StretchMode::None,
                        )?),
                    }),
                ],
            );
            pending = PendingRecordingTake::Audio {
                imported: Box::new(imported),
                batch,
                temporary_path: temporary_path.clone(),
            };
            self.recording
                .lock()
                .map_err(|_| DesktopError::StateLock)?
                .pending = Some(pending.clone());
        }
        let committed = match &pending {
            PendingRecordingTake::RawAudio { .. } => unreachable!("raw take was finalized above"),
            PendingRecordingTake::Audio {
                imported, batch, ..
            } => match expected_revision {
                Some(revision) => self.service.apply_imported_media_many_at_revision(
                    vec![imported.as_ref().clone()],
                    batch.clone(),
                    revision,
                    context.clone(),
                )?,
                None => self.service.apply_imported_media(
                    imported.as_ref().clone(),
                    batch.clone(),
                    context.clone(),
                )?,
            },
            PendingRecordingTake::Midi { batch, .. } => {
                let context = if matches!(context.actor(), Actor::User) {
                    context.with_source(ActionSource::Midi)
                } else {
                    context
                };
                let context = context.with_action_id("recording.midi_take");
                match expected_revision {
                    Some(revision) => {
                        self.service
                            .apply_batch_at_revision(batch.clone(), revision, context)?
                    }
                    None => self.service.apply_batch(batch.clone(), context)?,
                }
            }
        };
        let committed = CommitView::from(committed);
        let mut controller = self.recording.lock().map_err(|_| DesktopError::StateLock)?;
        if let PendingRecordingTake::Audio { temporary_path, .. } = &pending
            && let Err(error) = std::fs::remove_file(temporary_path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            // The project commit already succeeded. Retain the path in diagnostics via
            // stderr, but never report the recording as uncommitted and invite duplication.
            eprintln!("float-desktop: could not remove committed temporary take: {error}");
        }
        if let PendingRecordingTake::Audio { temporary_path, .. } = &pending {
            let _ = std::fs::remove_file(temporary_path.with_extension("capture.json"));
        }
        if let PendingRecordingTake::Midi { dropped, .. } = pending {
            controller.status.dropped_samples = dropped;
        }
        controller.pending = None;
        controller.status.recording = false;
        controller.status.recording_session_id = None;
        controller.recording_start_revision = None;
        Ok((controller.status.clone(), committed))
    }

    fn media_issues_for(&self, project: &float_core::Project) -> Vec<MediaIssueView> {
        float_persist::check_media_presence(&self.project_dir, project)
            .into_iter()
            .map(|presence| MediaIssueView {
                media_id: presence.media_id,
                proxy_ref: presence.proxy_ref,
                proxy_missing: presence.proxy_missing,
                original_ref: presence.original_ref,
                original_missing: presence.original_missing,
                storage_mode: presence.storage_mode,
            })
            .collect()
    }

    /// v3 §10.2 Phase 1: applies one missing-file resolution as a normal safe command.
    pub fn resolve_missing_media(
        &self,
        media_id: MediaId,
        action: MediaResolutionAction,
    ) -> Result<CommitView, DesktopError> {
        let snapshot = self.service.snapshot()?;
        let asset = snapshot
            .project()
            .media_asset(media_id)
            .ok_or_else(|| {
                DesktopError::Tool(
                    ToolError::new(
                        float_tools::ToolErrorCode::NotFound,
                        "Media asset not found.",
                    )
                    .with_detail("media_id", serde_json::json!(media_id)),
                )
            })?
            .clone();
        let resolution = match action {
            MediaResolutionAction::Relink { path } => {
                MissingFileResolution::Relink { new_original: path }
            }
            MediaResolutionAction::ContinueWithProxy => MissingFileResolution::ContinueWithProxy,
            MediaResolutionAction::SilencePlaceholder => MissingFileResolution::SilencePlaceholder,
        };
        let command =
            float_media::resolve_missing_original(&self.project_dir, &asset, &resolution)?;
        let batch = Batch::new(
            "Resolve missing media",
            vec![Command::SetMediaStorage(command)],
        );
        let result = self
            .service
            .apply_batch(batch, user_context(PermissionLevel::ExecuteSafe, false))?;
        Ok(CommitView::from(result))
    }

    /// v3 §8 Phase 1: writes one rotating autosave generation.
    pub fn autosave(&self, sequence: u64) -> Result<PathBuf, DesktopError> {
        let _save = self.save_lock.lock().map_err(|_| DesktopError::StateLock)?;
        let result = self.service.autosave_project_status(
            &self.project_dir,
            self.app_version.clone(),
            sequence,
            float_persist::DEFAULT_AUTOSAVE_GENERATIONS,
        )?;
        // Service completion order fences caller-thread reply scheduling. A
        // recovery generation never advances the manual-save commit point.
        self.saved_state
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .accept_capture(
                result.capture_outcome_sequence,
                result.plugin_state_capture_deferred,
                result.plugin_state_capture_incomplete,
                result.recovery_ahead_of_manifest,
            );
        Ok(result.path)
    }

    /// Returns the current committed revision without building the full state view.
    pub fn revision(&self) -> Result<u64, DesktopError> {
        Ok(self.service.snapshot()?.revision().get())
    }

    /// 再生または録音で、外部プラグインの完全状態取得が延期される状態か。
    pub fn transport_active(&self) -> bool {
        let transport = self.service.transport();
        transport.is_playing() || transport.is_recording()
    }

    /// Returns the small set of state needed to decide whether autosave should run.
    ///
    /// The project snapshot is structurally shared, so this does not build the UI's
    /// full state projection or clone plug-in parameter metadata. All non-built-in
    /// instances count, including unavailable instances that should be retried.
    pub(crate) fn autosave_status(&self) -> Result<(u64, bool, bool), DesktopError> {
        let snapshot = self.service.snapshot()?;
        let has_external_plugins = snapshot.project().tracks().iter().any(|track| {
            track
                .chain()
                .iter()
                .any(|effect| effect.plugin_id().backend != float_core::PluginBackendKind::BuiltIn)
        });
        let is_playing = self.service.transport().is_playing();
        Ok((snapshot.revision().get(), has_external_plugins, is_playing))
    }

    /// Subscribes to committed revisions from the Service thread.
    pub fn subscribe_revisions(
        &self,
    ) -> Result<std::sync::mpsc::Receiver<float_core::ProjectRevision>, DesktopError> {
        Ok(self.service.subscribe_revision()?)
    }

    /// Subscribes to process-wide draft lifecycle changes.
    pub fn subscribe_drafts(&self) -> std::sync::mpsc::Receiver<()> {
        self.tool_api.draft_store().subscribe()
    }

    /// Gives the internal harness the untruncated session history; public tools retain their cap.
    pub(crate) fn retained_history_snapshot(
        &self,
    ) -> Result<float_engine::EngineSnapshot, DesktopError> {
        Ok(self.service.snapshot()?)
    }

    /// Returns the committed project and its revision from one atomic snapshot.
    pub fn project_snapshot(&self) -> Result<(Project, ProjectRevision), DesktopError> {
        let snapshot = self.service.snapshot()?;
        Ok((snapshot.project().clone(), snapshot.revision()))
    }

    /// Commits `batch` under the caller's authenticated context, only while the
    /// project is still at `expected_revision`. Permission and destructive-action
    /// checks stay in the CommandBus; nothing is saved here.
    pub(crate) fn apply_batch_with_context(
        &self,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitView, DesktopError> {
        self.apply_batch_with_context_named_sound(batch, expected_revision, context, None)
    }

    /// Commits a single named preset load and binds its known name to the exact
    /// plug-in state captured from that same committed snapshot.
    pub(crate) fn apply_batch_with_context_named_sound(
        &self,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
        sound_name: Option<String>,
    ) -> Result<CommitView, DesktopError> {
        let state_refs = newly_loaded_plugin_states(&batch);
        let result = if state_refs.is_empty() || self.sound_capture.is_none() {
            self.service
                .apply_batch_at_revision(batch, expected_revision, context)?
        } else {
            let (result, snapshot) =
                self.service
                    .apply_batch_and_snapshot(batch, Some(expected_revision), context)?;
            self.learn_loaded_plugin_sounds_with_name(
                bind_committed_plugin_states(state_refs, snapshot.project()),
                sound_name,
            );
            result
        };
        Ok(CommitView::from(result))
    }

    /// Applies a safe untrusted WebView batch through the normal Service pipeline.
    pub fn apply_batch(&self, batch: Batch) -> Result<CommitView, DesktopError> {
        self.apply_batch_with_metadata(batch, ActionSource::Ui, None, None)
    }

    /// Applies a safe WebView batch with explicit Action metadata and optional snapshot fence.
    pub fn apply_batch_with_metadata(
        &self,
        batch: Batch,
        source: ActionSource,
        action_id: Option<ActionId>,
        base_revision: Option<u64>,
    ) -> Result<CommitView, DesktopError> {
        if batch_is_destructive(&batch) {
            return Err(DesktopError::Service(
                float_engine::EngineServiceError::Command(
                    float_core::CommandError::ConfirmationRequired {
                        kind: None,
                        unavailable_plugins: Vec::new(),
                    },
                )
                .into(),
            ));
        }
        let mut context = ui_batch_context(PermissionLevel::ExecuteSafe, false).with_source(source);
        if let Some(action_id) = action_id {
            context = context.with_action_id(action_id);
        }
        let state_refs = newly_loaded_plugin_states(&batch);
        let result = if state_refs.is_empty() || self.sound_capture.is_none() {
            if let Some(base_revision) = base_revision {
                self.service.apply_batch_at_revision(
                    batch,
                    ProjectRevision::new(base_revision),
                    context,
                )?
            } else {
                self.service.apply_batch(batch, context)?
            }
        } else {
            let expected_revision = base_revision.map(ProjectRevision::new);
            let (result, snapshot) =
                self.service
                    .apply_batch_and_snapshot(batch, expected_revision, context)?;
            self.learn_loaded_plugin_sounds(bind_committed_plugin_states(
                state_refs,
                snapshot.project(),
            ));
            result
        };
        Ok(CommitView::from(result))
    }

    /// Copies a non-master selection in one revision-fenced CommandBus action.
    pub fn duplicate_tracks(
        &self,
        track_ids: Vec<TrackId>,
        base_revision: u64,
        include_clips: bool,
    ) -> Result<CommitView, DesktopError> {
        self.apply_batch_with_metadata(
            Batch::new(
                "Duplicate tracks",
                vec![Command::DuplicateTracks(float_core::DuplicateTracks {
                    tracks: track_ids,
                    seed: uuid::Uuid::new_v4(),
                    include_clips,
                })],
            ),
            ActionSource::Ui,
            Some(ActionId::new("command.duplicate_tracks")),
            Some(base_revision),
        )
    }

    /// Creates one empty, meter-aware MIDI clip through the normal command pipeline.
    pub fn create_midi_clip(
        &self,
        track: TrackId,
        clip: ClipId,
        start_sample: i64,
        bars: u32,
    ) -> Result<CommitView, DesktopError> {
        if !(1..=64).contains(&bars) {
            return Err(DesktopError::InvalidMidiClipBars);
        }
        let start_sample = SampleTime::new(start_sample)?;
        let snapshot = self.service.snapshot()?;
        let project = snapshot.project();
        let Some(target) = project.track(track) else {
            return Err(DesktopError::InvalidMidiClipTarget);
        };
        if target.kind() != TrackKind::Midi {
            return Err(DesktopError::InvalidMidiClipTarget);
        }

        let start = project.meta().tempo_map().sample_to_beat(start_sample);
        let end = advance_musical_bars(project.meta().meter_map(), start, bars)?;
        let len = BeatTick::new(end.get() - start.get())?;
        let batch = Batch::new(
            "Create MIDI clip",
            vec![Command::AddClip(AddClip {
                track,
                clip,
                placement: ClipPlacement::Musical { start },
                extent: ClipExtent::Musical { len },
                content: ClipContent::Midi(MidiClipContent {
                    notes: Vec::new(),
                    events: Vec::new(),
                    local_start: BeatTick::ZERO,
                    local_len: len,
                }),
            })],
        );
        let result = self
            .service
            .apply_batch(batch, user_context(PermissionLevel::ExecuteSafe, false))?;
        Ok(CommitView::from(result))
    }

    /// Applies the editor's atomic move/paste plus automatic overlap cleanup.
    /// The narrow command allowlist restricts this endpoint to arrangement edits.
    pub fn apply_internal_arrangement_batch(
        &self,
        batch: Batch,
    ) -> Result<CommitView, DesktopError> {
        let has_primary = batch.commands.iter().any(|command| {
            matches!(
                command,
                Command::MoveClip(_) | Command::AddClip(_) | Command::DuplicateClip(_)
            )
        });
        let allowed = batch.commands.iter().all(|command| {
            matches!(
                command,
                Command::MoveClip(_)
                    | Command::AddClip(_)
                    | Command::DuplicateClip(_)
                    | Command::DeleteClip(_)
                    | Command::TrimClip(_)
                    | Command::SplitClip(_)
            )
        });
        if !has_primary || !allowed {
            return Err(DesktopError::NotDestructive);
        }
        let result = self
            .service
            .apply_batch(batch, user_context(PermissionLevel::ExecuteSafe, false))?;
        Ok(CommitView::from(result))
    }

    /// Updates one runtime track target without touching project or UI state.
    pub fn preview_track_param(
        &self,
        track: TrackId,
        value: TrackParam,
    ) -> Result<bool, DesktopError> {
        Ok(self.service.preview_track_param(track, value)?)
    }

    /// Retries one selected sandbox plug-in, or only unhealthy plug-ins when omitted.
    pub fn reinstantiate_plugins(&self, instance: Option<InstanceId>) -> Result<u64, DesktopError> {
        Ok(self.service.reinstantiate_plugin(instance)?.get())
    }

    /// Applies a destructive batch only with an internally supplied confirmation result.
    pub fn apply_confirmed_destructive(
        &self,
        batch: Batch,
        confirmed: bool,
        base_revision: u64,
    ) -> Result<CommitView, DesktopError> {
        self.apply_confirmed_destructive_with_metadata(
            batch,
            confirmed,
            ActionSource::Ui,
            None,
            base_revision,
        )
    }

    /// Applies a confirmed destructive batch with source and mandatory snapshot audit metadata.
    pub fn apply_confirmed_destructive_with_metadata(
        &self,
        batch: Batch,
        confirmed: bool,
        source: ActionSource,
        action_id: Option<ActionId>,
        base_revision: u64,
    ) -> Result<CommitView, DesktopError> {
        let mut context = ui_batch_context(
            PermissionLevel::ExecuteDestructiveRequiresConfirm,
            confirmed,
        )
        .with_source(source)
        .with_confirmation_target_only();
        if let Some(action_id) = action_id {
            context = context.with_action_id(action_id);
        }
        let result = self
            .service
            .apply_batch_at_revision(batch, ProjectRevision::new(base_revision), context)
            .map_err(|error| match error {
                EngineServiceThreadError::Service(
                    float_engine::EngineServiceError::NoConfirmationTarget,
                ) => DesktopError::NotDestructive,
                other => other.into(),
            })?;
        Ok(CommitView::from(result))
    }

    /// Imports one WAV and commits media, track, and clip creation as one batch.
    pub fn import_media_path(&self, source: &Path) -> Result<CommitView, DesktopError> {
        let _import_permit = self.admit_inline_import("Import audio")?;
        let snapshot = self.service.snapshot()?;
        let media_id = MediaId::from_uuid(Uuid::new_v4());
        let track_id = TrackId::from_uuid(Uuid::new_v4());
        let clip_id = ClipId::from_uuid(Uuid::new_v4());
        let importer =
            MediaImportService::new(&self.project_dir, snapshot.project().meta().sample_rate());
        let imported = importer.import_wav(source, media_id)?;
        let frames =
            i64::try_from(imported.buffer().frames()).map_err(|_| DesktopError::MediaTooLong)?;
        let track_name = source
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("Imported audio")
            .to_owned();
        let batch = Batch::new(
            format!("Import {track_name}"),
            vec![
                Command::AddMediaAsset(AddMediaAsset {
                    asset: imported.asset().clone(),
                }),
                Command::AddTrack(AddTrack {
                    id: track_id,
                    kind: TrackKind::Audio,
                    name: track_name,
                }),
                Command::AddClip(AddClip {
                    track: track_id,
                    clip: clip_id,
                    placement: ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    extent: ClipExtent::Samples { len: frames },
                    content: ClipContent::Audio(AudioClipContent::new(
                        media_id,
                        SampleTime::ZERO,
                        frames,
                        StretchMode::None,
                    )?),
                }),
            ],
        );
        let result = self.service.apply_imported_media(
            imported,
            batch,
            user_context(PermissionLevel::ExecuteSafe, false),
        )?;
        Ok(CommitView::from(result))
    }

    /// Imports WAVs and assigns each to one media slot of an instrument, atomically.
    ///
    /// ADR-0090: the assignment is a `SetPluginMedia` command, so it validates,
    /// diffs and undoes like any other edit. `parameters` travels in the same
    /// batch, which is what lets loading a sample also open the pad's envelope
    /// in one undo step instead of two edits the user has to reason about.
    pub fn load_instrument_media(
        &self,
        instance: float_core::InstanceId,
        assignments: &[(u32, PathBuf)],
        label: &str,
    ) -> Result<CommitView, DesktopError> {
        self.load_instrument_zones(instance, assignments, &[], &[], label)
    }

    /// Imports samples, assigns them to slots, empties the slots in
    /// `clear_slots` and applies `parameters`, all in one transaction.
    ///
    /// This is the general form: an instrument whose slots mean something to it
    /// (a sampler loading a whole starter instrument) says which zones it does
    /// not use and what its controls should be, so the whole change is one
    /// undo step rather than a load followed by edits the user has to guess at.
    pub fn load_instrument_zones(
        &self,
        instance: float_core::InstanceId,
        assignments: &[(u32, PathBuf)],
        parameters: &[(String, f64)],
        clear_slots: &[u32],
        label: &str,
    ) -> Result<CommitView, DesktopError> {
        let expected_revision = self.service.snapshot()?.revision();
        self.load_instrument_zones_with_context(
            InstrumentZoneLoad {
                instance,
                assignments,
                parameters,
                clear_slots,
                label,
                expected_revision,
            },
            user_context(PermissionLevel::ExecuteSafe, false),
        )
    }

    /// Imports and assigns samples as one revision-fenced transaction under `context`.
    pub(crate) fn load_instrument_zones_with_context(
        &self,
        load: InstrumentZoneLoad<'_>,
        context: ApplyContext,
    ) -> Result<CommitView, DesktopError> {
        let InstrumentZoneLoad {
            instance,
            assignments,
            parameters,
            clear_slots,
            label,
            expected_revision,
        } = load;
        if assignments.is_empty() {
            return Err(DesktopError::NoSamplesToLoad);
        }
        let _import_permit = self.admit_inline_import(label)?;
        let snapshot = self.service.snapshot()?;
        let plugin_id = instance_plugin_id(&snapshot, instance);
        let mut parameters: Vec<(String, f64)> = assignments
            .iter()
            .flat_map(|(slot, _)| crate::factory_kit::sample_loaded_parameters(&plugin_id, *slot))
            .chain(parameters.iter().cloned())
            .collect();
        // Deduplicate on the parameter id, keeping the caller's value: the
        // instrument knows better than the generic rule what its slot means.
        let mut seen = std::collections::HashSet::new();
        parameters.reverse();
        parameters.retain(|(id, _)| seen.insert(id.clone()));
        parameters.reverse();
        let importer =
            MediaImportService::new(&self.project_dir, snapshot.project().meta().sample_rate());
        let mut imported = Vec::with_capacity(assignments.len());
        let mut commands = Vec::new();
        for slot in clear_slots {
            commands.push(Command::SetPluginMedia(float_core::SetPluginMedia {
                instance,
                slot: *slot,
                media: None,
            }));
        }
        for (slot, path) in assignments {
            let media_id = MediaId::from_uuid(Uuid::new_v4());
            let media = importer.import_wav(path, media_id)?;
            commands.push(Command::AddMediaAsset(AddMediaAsset {
                asset: media.asset().clone(),
            }));
            commands.push(Command::SetPluginMedia(float_core::SetPluginMedia {
                instance,
                slot: *slot,
                media: Some(media_id),
            }));
            imported.push(media);
        }
        for (param_id, value) in &parameters {
            commands.push(Command::SetEffectParam(float_core::SetEffectParam {
                instance,
                param_id: param_id.clone(),
                value: *value,
            }));
        }
        let result = self.service.apply_imported_media_many_at_revision(
            imported,
            Batch::new(label.to_owned(), commands),
            expected_revision,
            context,
        )?;
        Ok(CommitView::from(result))
    }
    /// Empties one media slot of an instrument and restores the given parameters.
    ///
    /// The restore travels in the same batch so clearing a sample is one undo
    /// step that leaves the pad exactly as it was before the sample arrived.
    pub fn clear_instrument_media(
        &self,
        instance: float_core::InstanceId,
        slot: u32,
        label: &str,
    ) -> Result<CommitView, DesktopError> {
        self.clear_instrument_media_with_context(
            instance,
            slot,
            label,
            user_context(PermissionLevel::ExecuteSafe, false),
        )
    }

    /// Empties one instrument slot using the caller's authenticated context.
    pub fn clear_instrument_media_with_context(
        &self,
        instance: float_core::InstanceId,
        slot: u32,
        label: &str,
        context: ApplyContext,
    ) -> Result<CommitView, DesktopError> {
        let snapshot = self.service.snapshot()?;
        self.clear_instrument_media_at_revision_with_context(
            instance,
            slot,
            label,
            snapshot.revision(),
            context,
        )
    }

    /// Clears an instrument slot only if the caller's captured revision is current.
    pub fn clear_instrument_media_at_revision_with_context(
        &self,
        instance: float_core::InstanceId,
        slot: u32,
        label: &str,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitView, DesktopError> {
        let snapshot = self.service.snapshot()?;
        let parameters = crate::factory_kit::sample_cleared_parameters(
            &instance_plugin_id(&snapshot, instance),
            slot,
        );
        let mut commands = vec![Command::SetPluginMedia(float_core::SetPluginMedia {
            instance,
            slot,
            media: None,
        })];
        for (param_id, value) in &parameters {
            commands.push(Command::SetEffectParam(float_core::SetEffectParam {
                instance,
                param_id: param_id.clone(),
                value: *value,
            }));
        }
        let result = self.service.apply_batch_at_revision(
            Batch::new(label.to_owned(), commands),
            expected_revision,
            context,
        )?;
        Ok(CommitView::from(result))
    }
    /// Starts an import worker for `job_id`, registering it before the thread exists.
    ///
    /// `job_id` is supplied by the caller (ultimately the frontend) so a progress listener can
    /// be installed *before* any work starts. When the backend minted the id and returned it,
    /// a cache hit could complete — and emit `done` — before the client had subscribed, and
    /// the client then waited forever for an event that had already been delivered.
    fn spawn_import_job<S, F>(
        &self,
        app: S,
        source: &Path,
        job_id: String,
        fence: ImportCommitFence,
        build_batch: F,
    ) -> Result<String, DesktopError>
    where
        S: EventSink,
        F: FnOnce(&float_media::ImportedMedia, i64) -> Result<Batch, DesktopError> + Send + 'static,
    {
        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let file_name = source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();

        if !self.imports.register_pending(
            job_id.clone(),
            file_name,
            Arc::clone(&cancel),
            Arc::clone(&finished),
        ) {
            return Err(DesktopError::ImportsShuttingDown);
        }

        let service = self.service.clone();
        let project_dir = self.project_dir.clone();
        let source_path = source.to_path_buf();
        let thread_job_id = job_id.clone();
        let Some(commit_control) = self.imports.commit_control(&job_id) else {
            self.imports.abandon_pending(&job_id);
            return Err(DesktopError::StateLock);
        };
        let handle = std::thread::Builder::new()
            .name(format!("import-job-{job_id}"))
            .spawn(move || {
                run_import_job(
                    app,
                    service,
                    project_dir,
                    source_path,
                    thread_job_id,
                    fence.context,
                    fence.expected_revision,
                    cancel,
                    commit_control,
                    finished,
                    build_batch,
                );
            });

        match handle {
            Ok(handle) => {
                self.imports.attach_handle(&job_id, handle);
                Ok(job_id)
            }
            Err(_) => {
                self.imports.abandon_pending(&job_id);
                Err(DesktopError::StateLock)
            }
        }
    }

    /// Imports one WAV into an existing track as one batch, preserving source duration.
    pub fn import_media_to_track<S: EventSink>(
        &self,
        app: S,
        source: &Path,
        track_id: TrackId,
        start_sample: i64,
        job_id: String,
    ) -> Result<String, DesktopError> {
        self.import_media_at(
            app,
            source,
            Some(track_id),
            start_sample,
            job_id,
            None,
            None,
        )
    }

    /// Imports audio at the given position, optionally stretching its duration without changing pitch.
    ///
    /// `base_revision` binds the commit to the project the caller measured (for example the
    /// tempo a loop was stretched to); the import fails if the project changed meanwhile.
    #[allow(clippy::too_many_arguments)]
    pub fn import_media_at<S: EventSink>(
        &self,
        app: S,
        source: &Path,
        track: Option<TrackId>,
        start_sample: i64,
        job_id: String,
        stretch_factor: Option<f64>,
        base_revision: Option<u64>,
    ) -> Result<String, DesktopError> {
        self.spawn_audio_clip_import(
            app,
            source,
            (track, SampleTime::new(start_sample)?),
            job_id,
            ImportCommitFence {
                context: user_context(PermissionLevel::ExecuteSafe, false)
                    .with_source(ActionSource::Ui),
                expected_revision: base_revision.map(ProjectRevision::new),
            },
            stretch_factor,
        )
    }

    /// Imports media with authenticated caller identity while retaining the normal import worker.
    pub(crate) fn import_media_to_track_with_context<S: EventSink>(
        &self,
        app: S,
        source: &Path,
        track_id: TrackId,
        start_sample: i64,
        job_id: String,
        fence: ImportCommitFence,
    ) -> Result<String, DesktopError> {
        self.spawn_audio_clip_import(
            app,
            source,
            (Some(track_id), SampleTime::new(start_sample)?),
            job_id,
            fence,
            None,
        )
    }

    /// Imports audio to a new track using authenticated caller identity.
    pub(crate) fn import_media_new_track_with_context<S: EventSink>(
        &self,
        app: S,
        source: &Path,
        start_sample: i64,
        job_id: String,
        fence: ImportCommitFence,
    ) -> Result<String, DesktopError> {
        self.spawn_audio_clip_import(
            app,
            source,
            (None, SampleTime::new(start_sample)?),
            job_id,
            fence,
            None,
        )
    }

    fn spawn_audio_clip_import<S: EventSink>(
        &self,
        app: S,
        source: &Path,
        (track, start): (Option<TrackId>, SampleTime),
        job_id: String,
        fence: ImportCommitFence,
        stretch_factor: Option<f64>,
    ) -> Result<String, DesktopError> {
        // 400 / 20 BPM covers the full tempo UI range without accepting unbounded expansion.
        if stretch_factor.is_some_and(|factor| factor > 20.0) {
            return Err(DesktopError::ImportStretchTooLarge);
        }
        let stretch = stretch_factor
            .filter(|factor| *factor != 1.0)
            .map(StretchMode::rate)
            .transpose()?;
        let track_name = source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.spawn_import_job(app, source, job_id, fence, move |imported, frames| {
            let track_id = track.unwrap_or_else(|| TrackId::from_uuid(Uuid::new_v4()));
            let clip_id = ClipId::from_uuid(Uuid::new_v4());
            let mut commands = vec![Command::AddMediaAsset(AddMediaAsset {
                asset: imported.asset().clone(),
            })];
            if track.is_none() {
                commands.push(Command::AddTrack(AddTrack {
                    id: track_id,
                    kind: TrackKind::Audio,
                    name: track_name.clone(),
                }));
            }
            commands.push(Command::AddClip(AddClip {
                track: track_id,
                clip: clip_id,
                placement: ClipPlacement::Absolute { start },
                extent: ClipExtent::Samples { len: frames },
                content: ClipContent::Audio(AudioClipContent::new(
                    imported.asset().id(),
                    SampleTime::ZERO,
                    frames,
                    StretchMode::None,
                )?),
            }));
            if let Some(mode @ StretchMode::Rate(factor)) = stretch {
                commands.push(Command::SetClipStretch(float_core::SetClipStretch {
                    clip_id,
                    mode,
                    factor,
                }));
            }
            Ok(Batch::new(format!("Import {track_name}"), commands))
        })
    }

    /// Renders selected audio clips without track processing and replaces them in one history step.
    pub fn consolidate_clips(&self, clip_ids: Vec<ClipId>) -> Result<CommitView, DesktopError> {
        let _import_permit = self.admit_inline_import("Consolidate clips")?;
        if clip_ids.is_empty() {
            return Err(DesktopError::InvalidConsolidation);
        }
        let snapshot = self.service.snapshot()?;
        let project = snapshot.project();
        let selected: std::collections::HashSet<_> = clip_ids.iter().copied().collect();
        let mut source_track = None;
        let mut clips = Vec::new();
        for track in project.tracks() {
            for clip in track.clips() {
                if selected.contains(&clip.id) {
                    if source_track.is_some_and(|id| id != track.id())
                        || !matches!(clip.content, ClipContent::Audio(_))
                    {
                        return Err(DesktopError::InvalidConsolidation);
                    }
                    source_track = Some(track.id());
                    clips.push(clip.clone());
                }
            }
        }
        if clips.len() != selected.len() {
            return Err(DesktopError::InvalidConsolidation);
        }
        let source_track = project
            .track(source_track.ok_or(DesktopError::InvalidConsolidation)?)
            .ok_or(DesktopError::InvalidConsolidation)?;
        let tempo = project.meta().tempo_map();
        let mut start = i64::MAX;
        let mut end = i64::MIN;
        for clip in &clips {
            let clip_start = clip.placement.resolve_to_sample(tempo).get();
            let clip_len = match clip.extent {
                ClipExtent::Samples { len } => len,
                ClipExtent::Musical { len } => {
                    let start_beat = match clip.placement {
                        ClipPlacement::Musical { start } => start,
                        ClipPlacement::Absolute { start } => tempo.sample_to_beat(start),
                    };
                    let end_beat = float_core::BeatTick::new(
                        start_beat
                            .get()
                            .checked_add(len.get())
                            .ok_or(DesktopError::InvalidConsolidation)?,
                    )?;
                    tempo
                        .beat_to_sample(end_beat)
                        .get()
                        .saturating_sub(clip_start)
                }
            };
            start = start.min(clip_start);
            end = end.max(clip_start.saturating_add(clip_len));
        }
        if start < 0 || end <= start {
            return Err(DesktopError::InvalidConsolidation);
        }

        let clean_track = Track::from_parts(
            source_track.id(),
            TrackKind::Audio,
            source_track.name(),
            clips,
            Vec::new(),
            Vec::new(),
            TrackMixState::default(),
        );
        let clean_project = Project::new(
            project.meta().clone(),
            vec![clean_track],
            MixerState::new(None),
            project.pool().to_vec(),
        )?;
        let render = self
            .service
            .render_project(clean_project, start as u64, end as u64)?;
        let media_id = MediaId::from_uuid(Uuid::new_v4());
        let new_clip_id = ClipId::from_uuid(Uuid::new_v4());
        let staging = self
            .project_dir
            .join("consolidated")
            .join(format!("{}.wav", media_id.as_uuid()));
        float_media::write_f32_wave(&staging, &render.samples, 2, render.sample_rate)?;
        let importer = MediaImportService::new(&self.project_dir, render.sample_rate);
        let imported = importer.import_wav(&staging, media_id)?;
        let _ = std::fs::remove_file(&staging);
        let frames =
            i64::try_from(imported.buffer().frames()).map_err(|_| DesktopError::MediaTooLong)?;
        let mut commands = vec![
            Command::AddMediaAsset(AddMediaAsset {
                asset: imported.asset().clone(),
            }),
            Command::AddClip(AddClip {
                track: source_track.id(),
                clip: new_clip_id,
                placement: ClipPlacement::Absolute {
                    start: SampleTime::new(start)?,
                },
                extent: ClipExtent::samples(frames)?,
                content: ClipContent::Audio(AudioClipContent::new(
                    media_id,
                    SampleTime::ZERO,
                    frames,
                    StretchMode::None,
                )?),
            }),
        ];
        commands.extend(
            clip_ids
                .into_iter()
                .map(|clip| Command::DeleteClip(DeleteClip { clip })),
        );
        let result = self.service.apply_imported_media(
            imported,
            Batch::new("Consolidate clips", commands),
            user_context(PermissionLevel::ExecuteDestructiveRequiresConfirm, true),
        )?;
        Ok(CommitView::from(result))
    }

    /// Returns binary waveform peak data: `bins × 8` bytes (min_f32_LE, max_f32_LE per bin).
    pub fn query_peaks(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Result<Vec<u8>, DesktopError> {
        self.service
            .query_peaks(media_id, channel, start_frame, end_frame, bins)
            .map_err(DesktopError::Service)?
            .ok_or_else(|| {
                DesktopError::Tool(
                    float_tools::ToolError::new(
                        float_tools::ToolErrorCode::NotFound,
                        "Media asset not found or channel out of range.",
                    )
                    .with_detail("media_id", serde_json::json!(media_id)),
                )
            })
    }

    /// Returns waveform samples and the exact source range represented by them.
    pub fn query_peaks_with_coverage(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Result<PeakQueryView, DesktopError> {
        let result = self
            .service
            .query_peaks_with_coverage(media_id, channel, start_frame, end_frame, bins)
            .map_err(DesktopError::Service)?
            .ok_or_else(|| {
                DesktopError::Tool(float_tools::ToolError::new(
                    float_tools::ToolErrorCode::NotFound,
                    "Media asset not found or channel out of range.",
                ))
            })?;
        let data = result
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect();
        Ok(PeakQueryView {
            channels: result.channels,
            data,
            start_frame: result.start_frame,
            end_frame: result.end_frame,
            clamped: result.clamped,
        })
    }

    /// Drains the RT graph's lock-free post-fader peak accumulators.
    pub fn query_track_meters(&self) -> Result<Vec<TrackMeterView>, DesktopError> {
        Ok(self
            .service
            .query_track_meters()?
            .into_iter()
            .map(|(track_id, peak_l, peak_r)| TrackMeterView {
                track_id,
                peak_l,
                peak_r,
            })
            .collect())
    }

    /// Returns master LUFS and true peak without running analysis on the RT thread.
    pub fn query_master_meter(&self) -> Result<MasterMeterView, DesktopError> {
        let meter = self.service.query_master_meter()?;
        Ok(MasterMeterView {
            lufs_m: meter.lufs_m,
            lufs_s: meter.lufs_s,
            lufs_i: meter.lufs_i,
            true_peak_db: meter.true_peak_db,
        })
    }

    /// Drains built-in compressor, limiter, and gate gain-reduction peaks.
    pub fn query_gain_reduction_meters(&self) -> Result<Vec<GainReductionView>, DesktopError> {
        Ok(self
            .service
            .query_gain_reduction_meters()?
            .into_iter()
            .map(|meter| GainReductionView {
                instance_id: meter.instance_id,
                gain_reduction_db: meter.gain_reduction_db,
            })
            .collect())
    }

    /// Returns the latest fixed-bin master spectrum calculated on the Service thread.
    pub fn query_master_spectrum(&self) -> Result<MasterSpectrumView, DesktopError> {
        let spectrum = self.service.query_master_spectrum()?;
        Ok(MasterSpectrumView {
            sample_rate: spectrum.sample_rate,
            fft_size: spectrum.fft_size,
            bin_hz: spectrum.bin_hz,
            magnitudes_db: spectrum.magnitudes_db,
        })
    }

    /// Atomically saves the current project and returns the saved revision.
    pub fn save_project(&self) -> Result<u64, DesktopError> {
        Ok(self
            .save_project_result()?
            .manifest()
            .project_revision()
            .get())
    }

    pub(crate) fn save_project_result(
        &self,
    ) -> Result<float_engine::EngineSaveResult, DesktopError> {
        self.save_project_result_with_context(None)
    }

    pub(crate) fn save_project_result_with_context(
        &self,
        context: Option<ApplyContext>,
    ) -> Result<float_engine::EngineSaveResult, DesktopError> {
        self.save_project_result_with_context_at_revision(context, None)
    }

    pub(crate) fn save_project_result_with_context_at_revision(
        &self,
        context: Option<ApplyContext>,
        expected_revision: Option<ProjectRevision>,
    ) -> Result<float_engine::EngineSaveResult, DesktopError> {
        let _save = self.save_lock.lock().map_err(|_| DesktopError::StateLock)?;
        if let Some(expected) = expected_revision {
            let (_, current) = self.project_snapshot()?;
            if current != expected {
                return Err(float_engine::EngineServiceThreadError::Service(
                    float_engine::EngineServiceError::Command(
                        float_core::CommandError::StaleDraft {
                            base: expected.get(),
                            current: current.get(),
                        },
                    ),
                )
                .into());
            }
        }
        // A revision-fenced request must be accepted by Service before writing
        // its production sidecar. Keep ordinary UI saves in their original order.
        let production_fingerprint = if expected_revision.is_none() {
            Some(self.tool_api.production_store().persist_current_state()?)
        } else {
            None
        };
        let result = self.service.save_project_with_context_at_revision(
            &self.project_dir,
            self.app_version.clone(),
            context,
            expected_revision,
        )?;
        let production_fingerprint = match production_fingerprint {
            Some(fingerprint) => fingerprint,
            None => self.tool_api.production_store().persist_current_state()?,
        };
        let revision = result.manifest().project_revision().get();
        if let Some(container) = &self.container {
            let mut packed = self
                .packed_revision
                .lock()
                .map_err(|_| DesktopError::StateLock)?;
            // Repacking costs I/O proportional to the whole project. Skip it when this
            // revision is already packed and the save captured nothing new; plug-in state
            // that was deferred or incomplete may still differ, so those always repack.
            let pack_key = (revision, production_fingerprint.clone());
            let up_to_date = *packed == Some(pack_key.clone())
                && !result.plugin_state_capture_deferred
                && !result.plugin_state_capture_incomplete
                && container.is_file();
            if !up_to_date {
                // Until the pack lands, the change is saved only in the working copy and
                // the session stays dirty, so the next save retries the pack.
                float_persist::container::pack_container(&self.project_dir, container)?;
                *packed = Some(pack_key);
            }
        }
        self.saved_state
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .accept_manual(
                result.capture_outcome_sequence,
                revision,
                result.plugin_state_capture_deferred,
                result.plugin_state_capture_incomplete,
            );
        *self
            .saved_production_fingerprint
            .lock()
            .map_err(|_| DesktopError::StateLock)? = Some(production_fingerprint);
        if !result.plugin_state_capture_deferred && !result.plugin_state_capture_incomplete {
            self.enqueue_saved_plugin_sounds(result.saved_plugin_states());
        }
        Ok(result)
    }

    pub(crate) fn with_sound_library(
        mut self,
        config_dir: PathBuf,
        catalog: crate::plugin_catalog::PluginCatalogManager,
    ) -> Self {
        self.agent_sound_source = Some((catalog.clone(), config_dir.clone()));
        if std::env::var_os("FLOAT_DISABLE_SOUND_CAPTURE").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            return self;
        }
        let catalog_subscription = catalog.subscribe();
        self.sound_capture = crate::sound_capture::SoundCaptureWorker::new(
            config_dir,
            catalog,
            Arc::clone(&self.save_lock),
        )
        .ok()
        .map(Arc::new);
        if let Some(worker) = &self.sound_capture {
            let worker = Arc::downgrade(worker);
            let service = Arc::downgrade(&self.service);
            let project_dir = self.project_dir.clone();
            let _ = std::thread::Builder::new()
                .name("float-sound-catalog-watch".to_owned())
                .spawn(move || {
                    sound_catalog_watch(catalog_subscription, worker, service, project_dir);
                });
        }
        if let Ok((project, _)) = self.project_snapshot()
            && let Some(worker) = &self.sound_capture
        {
            worker.enqueue(self.project_dir.clone(), &project);
        }
        self
    }

    /// Loads the same sound candidates as the shared desktop agent adapter.
    pub(crate) fn agent_sound_catalog(
        &self,
        method: &str,
    ) -> crate::agent_music_operations::SoundCatalog {
        use crate::agent_music_operations::SoundCatalog;
        self.agent_sound_source
            .as_ref()
            .map_or_else(SoundCatalog::builtin, |(catalog, dir)| {
                SoundCatalog::from_manager(catalog, dir, method)
            })
    }

    fn enqueue_saved_plugin_sounds(
        &self,
        saved_states: &[(float_core::PluginId, float_core::StateBlobRef)],
    ) {
        if let Some(worker) = &self.sound_capture {
            for (plugin_id, state_ref) in saved_states {
                worker.enqueue_committed_plugin_state_named(
                    self.project_dir.clone(),
                    plugin_id.clone(),
                    state_ref.clone(),
                    None,
                );
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_sound_capture_active_for_test(&self, active: bool) {
        self.sound_capture
            .as_ref()
            .unwrap()
            .set_active_for_test(active);
    }

    pub(crate) fn plugin_sound_capture_status(&self) -> serde_json::Value {
        self.sound_capture.as_ref().map_or_else(
            || serde_json::json!({"enabled":false}),
            |worker| worker.status(),
        )
    }

    /// Records the sound of a plug-in after its editor closes.
    pub fn learn_closed_plugin_sound(
        &self,
        instance: InstanceId,
        editor: float_engine::NativePluginEditor,
    ) {
        if let Some(worker) = &self.sound_capture
            && let Ok(snapshot) = self.service.snapshot()
            && !self.service.transport().is_playing()
            && !self.service.transport().is_recording()
            && matches!(self.native_plugin_editor(instance), Ok(Some(current)) if current.same_processor(&editor))
            && let Some(effect) = snapshot
                .project()
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .find(|effect| effect.id() == instance)
        {
            worker.enqueue_native(effect.plugin_id().clone(), editor, self.service.transport());
        }
    }

    fn learn_loaded_plugin_sounds(
        &self,
        loaded_states: Vec<(float_core::PluginId, float_core::StateBlobRef)>,
    ) {
        self.learn_loaded_plugin_sounds_with_name(loaded_states, None);
    }

    fn learn_loaded_plugin_sounds_with_name(
        &self,
        loaded_states: Vec<(float_core::PluginId, float_core::StateBlobRef)>,
        sound_name: Option<String>,
    ) {
        if loaded_states.is_empty() {
            return;
        }
        if let Some(worker) = &self.sound_capture {
            for (plugin_id, state_ref) in loaded_states {
                worker.enqueue_committed_plugin_state_named(
                    self.project_dir.clone(),
                    plugin_id,
                    state_ref,
                    sound_name.clone(),
                );
            }
        }
    }

    pub(crate) fn learn_named_plugin_sound(
        &self,
        plugin_id: float_core::PluginId,
        state_ref: float_core::StateBlobRef,
        sound_name: String,
    ) {
        if let Some(worker) = &self.sound_capture {
            worker.enqueue_committed_plugin_state_named(
                self.project_dir.clone(),
                plugin_id,
                state_ref,
                Some(sound_name),
            );
        }
    }

    pub(crate) fn shutdown_sound_capture(&self) {
        if let Some(worker) = &self.sound_capture {
            worker.cancel();
        }
    }

    /// Whether this session edits a directory-form project that can be converted.
    pub fn is_directory_project(&self) -> bool {
        self.container.is_none()
    }

    /// Writes the open directory-form project as a new single-file project at
    /// `destination` (ADR 0108). The directory project stays open and unchanged, and the
    /// new file is a separate copy: nothing is moved or replaced.
    pub fn convert_to_single_file(
        &self,
        destination: &std::path::Path,
    ) -> Result<(), DesktopError> {
        if self.container.is_some() {
            return Err(DesktopError::AlreadySingleFile);
        }
        let valid_name = destination
            .extension()
            .is_some_and(|ext| ext == "floatproj");
        let inside_project = std::path::absolute(destination)
            .ok()
            .zip(std::path::absolute(&self.project_dir).ok())
            .is_none_or(|(destination, project)| destination.starts_with(project));
        if !valid_name || inside_project || std::fs::symlink_metadata(destination).is_ok() {
            return Err(DesktopError::InvalidConversionTarget);
        }
        self.save_complete_project()?;
        let _save = self.save_lock.lock().map_err(|_| DesktopError::StateLock)?;
        float_persist::container::pack_new_container(&self.project_dir, destination)
            .map_err(DesktopError::ConversionFailed)
    }

    /// Saves a stopped project before opening another project or creating a template.
    /// Keeps the current session open if any vendor state is still unavailable.
    pub fn save_complete_project(&self) -> Result<u64, DesktopError> {
        self.transport_control(TransportAction::Stop)?;
        let result = self.save_project_result()?;
        if result.plugin_state_capture_incomplete || result.plugin_state_capture_deferred {
            return Err(DesktopError::PluginStateIncomplete);
        }
        Ok(result.manifest().project_revision().get())
    }

    /// Applies one runtime-only transport action.
    pub fn transport_control(
        &self,
        action: TransportAction,
    ) -> Result<TransportStateView, DesktopError> {
        let result = match action {
            TransportAction::Play => self.tool_api.transport_play(),
            TransportAction::Stop => self.tool_api.transport_stop(),
            TransportAction::Seek { sample } => self.tool_api.transport_seek(sample),
            TransportAction::SetLoop {
                enabled,
                start_sample,
                end_sample,
            } => {
                self.tool_api.execute_commands(Batch::new(
                    "Set cycle region",
                    vec![Command::SetLoopRegion(SetLoopRegion {
                        enabled,
                        start_sample,
                        end_sample,
                    })],
                ))?;
                let transport = self.service.transport();
                Ok(TransportStateView {
                    playing: transport.is_playing(),
                    plugin_state_capture_active: transport.plugin_state_capture_active(),
                    position_sample: transport.position(),
                    loop_enabled: transport.loop_enabled(),
                    loop_start: transport.loop_start(),
                    loop_end: transport.loop_end(),
                    note_chase_enabled: transport.note_chase_enabled(),
                })
            }
        }?;
        Ok(result)
    }

    /// One supervision tick of a native editor's Space queue. The queue is bound to a registration ticket
    /// issued to `source`; when no ticket can be issued (all live slots taken) nothing is taken from the
    /// shared counter, so the presses stay queued at the source and the refusal is observable by retry.
    pub fn native_toggle_tick(
        &self,
        instance: InstanceId,
        source: &str,
        take: impl FnOnce(u32) -> u32,
    ) {
        let Ok(mut queues) = self.native_toggle_queues.lock() else {
            return;
        };
        use std::collections::hash_map::Entry;
        let queue = match queues.entry(instance) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let Ok(ticket) = self.transport_register(source) else {
                    return;
                };
                entry.insert(crate::transport_toggle::NativeToggleQueue::new(ticket))
            }
        };
        queue.tick(take, &|id| self.transport_toggle(source, id).is_ok());
    }

    /// Editor closed: deliver what is already queued (bounded attempts), then retire the ticket. Anything
    /// still undeliverable is cancelled with the ticket and can never execute later.
    pub fn native_toggle_close(&self, instance: InstanceId, source: &str) {
        let queue = self
            .native_toggle_queues
            .lock()
            .ok()
            .and_then(|mut queues| queues.remove(&instance));
        if let Some(mut queue) = queue {
            queue.finish(&|id| self.transport_toggle(source, id).is_ok());
            let _ = self.transport_release(source, queue.client());
        }
    }

    /// Issues a transport registration ticket bound to `source` (a window label or native instance).
    pub fn transport_register(&self, source: &str) -> Result<String, DesktopError> {
        self.transport_register_in_window(source, 0)
    }

    /// Issues a ticket bound to `source` and the concrete window generation that owns it.
    pub fn transport_register_in_window(
        &self,
        source: &str,
        window: u64,
    ) -> Result<String, DesktopError> {
        self.transport_toggles
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .register_in_window(source, window)
            .map_err(ledger_error::<()>)
    }

    /// Retires a ticket of `source` and frees its slot.
    pub fn transport_release(&self, source: &str, ticket: &str) -> Result<(), DesktopError> {
        self.transport_release_in_window(source, 0, ticket)
    }

    /// Releases a transport ticket within its original window generation.
    pub fn transport_release_in_window(
        &self,
        source: &str,
        window: u64,
        ticket: &str,
    ) -> Result<(), DesktopError> {
        self.transport_toggles
            .lock()
            .map_err(|_| DesktopError::StateLock)?
            .release_in_window(source, window, ticket)
            .map_err(ledger_error::<()>)
    }

    /// Toggles play/stop for one physical request id of a registered ticket, acknowledged and idempotent.
    ///
    /// The decision and the flip are one compare-exchange in the engine transport, so overlapping requests
    /// alternate; a retried id replays its recorded result instead of toggling again.
    pub fn transport_toggle(
        &self,
        source: &str,
        request_id: &str,
    ) -> Result<TransportStateView, DesktopError> {
        self.transport_toggle_in_window(source, 0, request_id)
    }

    /// Applies a deduplicated toggle from a live window generation.
    pub fn transport_toggle_in_window(
        &self,
        source: &str,
        window: u64,
        request_id: &str,
    ) -> Result<TransportStateView, DesktopError> {
        let mut ledger = self
            .transport_toggles
            .lock()
            .map_err(|_| DesktopError::StateLock)?;
        ledger
            .apply_in_window(source, window, request_id, || {
                self.tool_api.transport_toggle().map_err(DesktopError::from)
            })
            .map_err(ledger_error)
    }

    /// A concrete window was destroyed: retires exactly the tickets that window generation owns.
    ///
    /// Ordered with every in-flight or queued toggle by the ledger mutex, so a request either committed
    /// before the retirement or is refused after it. Other windows, and a newer window with the same
    /// label, keep their tickets. Returns the number of retired tickets.
    pub fn transport_retire_window(&self, source: &str, window: u64) -> usize {
        self.transport_toggles
            .lock()
            .map(|mut ledger| ledger.retire_window(source, window))
            .unwrap_or(0)
    }

    /// Project handoff / shutdown: retires every ticket, cancels native queues, refuses new requests.
    ///
    /// Queued presses of the outgoing project can therefore never change playback of the successor, and a
    /// stale client's next attempt is refused before it can touch the transport. The queue lock is taken
    /// first and held across the ledger seal, so a native tick sees either the old session or the sealed one.
    pub(crate) fn transport_seal_for_handoff(&self) {
        let mut queues = self.native_toggle_queues.lock();
        if let Ok(queues) = queues.as_mut() {
            queues.clear();
        }
        if let Ok(mut ledger) = self.transport_toggles.lock() {
            ledger.seal();
        }
    }

    /// An aborted handoff keeps this project: admits registrations again (retired tickets stay retired).
    pub(crate) fn transport_reopen_after_handoff(&self) {
        if let Ok(mut ledger) = self.transport_toggles.lock() {
            ledger.reopen();
        }
    }

    /// Lists process-wide MCP proposals.
    pub fn list_drafts(&self) -> Result<Vec<DraftView>, DesktopError> {
        Ok(self.tool_api.list_drafts()?)
    }

    /// Invokes the same production API used by MCP and headless clients.
    pub fn agent_call(
        &self,
        method: String,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, DesktopError> {
        Ok(self.tool_api.agent_call(&method, params)?)
    }

    /// Returns the Tool API for one Partner run. Its commits join one Undo
    /// group labelled `label`, and it audits as a run-specific AI session.
    pub(crate) fn agent_run_api(&self, run_id: Uuid, label: String) -> ToolApi {
        self.tool_api.for_agent_run(
            format!("partner-run-{run_id}"),
            Some(float_core::UndoGroup { id: run_id, label }),
        )
    }

    /// Project directory, used only to derive opaque per-project keys.
    pub(crate) fn project_location(&self) -> &std::path::Path {
        self.container.as_deref().unwrap_or(&self.project_dir)
    }

    /// Returns the shared production tool catalog.
    pub fn get_agent_tools(&self) -> Vec<float_tools::AgentToolDescription> {
        self.tool_api.shared_agent_tool_descriptions()
    }

    /// Returns the complete shared Action Registry for generated UI and help.
    pub fn action_registry(&self) -> Vec<float_core::ActionDefinition> {
        float_core::action_registry()
    }

    /// Creates a newly validated AI draft from enabled plan steps and strength.
    pub fn edit_draft_plan(
        &self,
        draft_id: Uuid,
        enabled_command_indices: Vec<usize>,
        strength: f32,
    ) -> Result<ProposalResult, DesktopError> {
        Ok(self
            .tool_api
            .edit_draft_plan(draft_id, enabled_command_indices, strength)?)
    }

    /// Validates and stores an in-process AI plan without committing it.
    pub fn propose_ai_batch(&self, batch: Batch) -> Result<ProposalResult, DesktopError> {
        Ok(self.tool_api.propose_commands(batch, None)?)
    }

    /// Revalidates an AI draft against the latest project snapshot.
    pub fn retry_draft(&self, draft_id: Uuid) -> Result<ProposalResult, DesktopError> {
        Ok(self.tool_api.retry_draft(draft_id)?)
    }

    /// Cancels a pending AI draft without applying it.
    pub fn cancel_draft(&self, draft_id: Uuid) -> Result<RejectDraftResult, DesktopError> {
        Ok(self.tool_api.cancel_draft(draft_id)?)
    }

    /// Returns a small semantic-layer summary for the desktop UI.
    pub fn semantic_summary(&self) -> Result<DesktopSemanticSummary, DesktopError> {
        let overview = self.tool_api.get_project_overview()?;
        let first_track = overview
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Audio);
        let similarity = if let Some(track) = first_track {
            self.tool_api.semantic_similarity_search(
                float_tools::AnalysisTarget::Track {
                    track_id: track.track_id,
                },
                3,
            )?
        } else {
            SemanticSearchResult {
                semantic_available: false,
                matches: Vec::new(),
            }
        };
        let drafts = self.tool_api.list_drafts()?;
        let draft_ids = drafts.iter().take(3).map(|draft| draft.draft_id).collect();
        let range = SampleRange {
            start_sample: 0,
            end_sample: 1_024,
        };
        let diversification = self
            .tool_api
            .semantic_diversify_proposals(draft_ids, range)?;
        Ok(DesktopSemanticSummary {
            semantic_available: similarity.semantic_available || diversification.semantic_available,
            similarity,
            diversification,
        })
    }

    /// Renders current-state preview audio for trusted local A/B playback.
    pub fn render_preview(&self, range: SampleRange) -> Result<PreviewResult, DesktopError> {
        Ok(self.tool_api.render_preview(range)?)
    }

    /// Renders and analyzes the whole mix (or `range`) read-only for the Analysis tab.
    pub fn analyze_project(
        &self,
        range: Option<SampleRange>,
    ) -> Result<float_tools::ProjectAnalysisResult, DesktopError> {
        Ok(self.tool_api.analyze_project(range)?)
    }

    /// Compares current and draft states without committing or swapping the RT graph.
    /// Audio samples are cached in memory for lazy binary retrieval and omitted from the returned result.
    pub fn compare_preview(
        &self,
        draft_id: Uuid,
        range: Option<SampleRange>,
    ) -> Result<ComparePreviewResult, DesktopError> {
        let range = match range {
            Some(r) => r,
            None => self.tool_api.resolve_draft_preview_range(draft_id)?,
        };
        let mut compared = self.tool_api.compare_preview(draft_id, range)?;

        if let Ok(mut cache) = self.preview_audio_cache.lock() {
            if cache.len() >= 6 {
                cache.clear();
            }
            cache.insert(
                (draft_id, float_tools::PreviewAudioTarget::Base),
                (
                    compared.base.range,
                    std::mem::take(&mut compared.base.audio),
                ),
            );
            cache.insert(
                (draft_id, float_tools::PreviewAudioTarget::Proposed),
                (
                    compared.proposed.range,
                    std::mem::take(&mut compared.proposed.audio),
                ),
            );
        } else {
            compared.base.audio.clear();
            compared.proposed.audio.clear();
        }

        Ok(compared)
    }

    /// Returns interleaved stereo PCM audio (f32 little-endian bytes) for a preview target.
    pub fn get_preview_audio(
        &self,
        draft_id: Uuid,
        target: float_tools::PreviewAudioTarget,
        range: Option<SampleRange>,
    ) -> Result<Vec<u8>, DesktopError> {
        if let Ok(cache) = self.preview_audio_cache.lock()
            && let Some((cached_range, audio)) = cache.get(&(draft_id, target))
            && (range.is_none() || range == Some(*cached_range))
        {
            return Ok(pcm_f32_to_le_bytes(audio));
        }

        let range = match range {
            Some(r) => r,
            None => self.tool_api.resolve_draft_preview_range(draft_id)?,
        };
        let audio = self
            .tool_api
            .render_preview_audio(draft_id, target, range)?;
        Ok(pcm_f32_to_le_bytes(&audio))
    }

    /// Removes retained rejected and expired drafts.
    pub fn clean_drafts(&self) -> Result<usize, DesktopError> {
        Ok(self.tool_api.clean_inactive_drafts()?)
    }

    /// Refines an existing draft with parent linkage and routing validation.
    pub fn refine_draft(
        &self,
        parent_draft_id: Uuid,
        routing: float_core::RefineRouting,
        batch_delta: Batch,
        rationale_ref: Option<String>,
    ) -> Result<ProposalResult, DesktopError> {
        let result = self.tool_api.refine_draft(
            parent_draft_id,
            routing,
            batch_delta,
            rationale_ref,
            false,
            None,
        )?;
        Ok(result.proposal)
    }

    /// Returns the source batch for a trusted desktop refinement request.
    pub fn draft_source_batch(&self, draft_id: Uuid) -> Result<Batch, DesktopError> {
        Ok(self.tool_api.draft_source_batch(draft_id)?)
    }

    /// Refines a draft while allowing the configured local ONNX refine model to
    /// adjust supported mixer/effect parameters before routing validation.
    pub fn refine_draft_with_model(
        &self,
        parent_draft_id: Uuid,
        routing: float_core::RefineRouting,
        batch_delta: Batch,
        rationale_ref: Option<String>,
    ) -> Result<ProposalResult, DesktopError> {
        let result = self.tool_api.refine_draft(
            parent_draft_id,
            routing,
            batch_delta,
            rationale_ref,
            true,
            None,
        )?;
        Ok(result.proposal)
    }

    /// Refines all scalable parent steps with a bounded natural-language strength.
    pub fn refine_draft_strength(
        &self,
        parent_draft_id: Uuid,
        strength: f32,
        rationale_ref: Option<String>,
    ) -> Result<ProposalResult, DesktopError> {
        let result =
            self.tool_api
                .refine_draft_strength(parent_draft_id, strength, rationale_ref, true)?;
        Ok(result.proposal)
    }

    /// Returns stable editable parameter metadata.
    pub fn parameter_metadata(&self) -> Result<Vec<ParameterMetadata>, DesktopError> {
        Ok(self.tool_api.get_parameter_metadata()?)
    }

    /// Adopts one proposal after a trusted UI decision.
    pub fn adopt_draft(&self, draft_id: Uuid, confirmed: bool) -> Result<CommitView, DesktopError> {
        Ok(self
            .tool_api
            .adopt_draft_from_trusted_ui(draft_id, confirmed)?)
    }

    /// Rejects one proposal after a trusted UI decision.
    pub fn reject_draft(&self, draft_id: Uuid) -> Result<RejectDraftResult, DesktopError> {
        Ok(self.tool_api.reject_draft_from_trusted_ui(draft_id)?)
    }

    /// Applies one snapshot undo.
    pub fn undo(&self, confirmed: bool) -> Result<HistoryMoveView, DesktopError> {
        let result = self.service.undo(
            CommandPolicy::for_level(
                PermissionLevel::ExecuteDestructiveRequiresConfirm,
                MAX_UI_BATCH_SIZE,
            )
            .with_history_budget(float_tools::DEFAULT_MAX_HISTORY_SIZE),
            confirmed,
        )?;
        Ok(HistoryMoveView {
            revision: result.revision().get(),
            diff_summary: summarize_diff(result.structured_diff()),
        })
    }

    /// Applies one snapshot undo only if it still targets the revision supplied by the caller.
    pub fn undo_at_revision(
        &self,
        expected_revision: u64,
        confirmed: bool,
    ) -> Result<HistoryMoveView, DesktopError> {
        let result = self.service.undo_at_revision(
            expected_revision,
            CommandPolicy::for_level(
                PermissionLevel::ExecuteDestructiveRequiresConfirm,
                MAX_UI_BATCH_SIZE,
            )
            .with_history_budget(float_tools::DEFAULT_MAX_HISTORY_SIZE),
            confirmed,
        )?;
        Ok(HistoryMoveView {
            revision: result.revision().get(),
            diff_summary: summarize_diff(result.structured_diff()),
        })
    }

    /// Applies one snapshot redo.
    pub fn redo(&self, confirmed: bool) -> Result<HistoryMoveView, DesktopError> {
        let result = self.service.redo(
            CommandPolicy::for_level(
                PermissionLevel::ExecuteDestructiveRequiresConfirm,
                MAX_UI_BATCH_SIZE,
            )
            .with_history_budget(float_tools::DEFAULT_MAX_HISTORY_SIZE),
            confirmed,
        )?;
        Ok(HistoryMoveView {
            revision: result.revision().get(),
            diff_summary: summarize_diff(result.structured_diff()),
        })
    }

    /// Applies one snapshot redo only if it still targets the revision supplied by the caller.
    pub fn redo_at_revision(
        &self,
        expected_revision: u64,
        confirmed: bool,
    ) -> Result<HistoryMoveView, DesktopError> {
        let result = self.service.redo_at_revision(
            expected_revision,
            CommandPolicy::for_level(
                PermissionLevel::ExecuteDestructiveRequiresConfirm,
                MAX_UI_BATCH_SIZE,
            )
            .with_history_budget(float_tools::DEFAULT_MAX_HISTORY_SIZE),
            confirmed,
        )?;
        Ok(HistoryMoveView {
            revision: result.revision().get(),
            diff_summary: summarize_diff(result.structured_diff()),
        })
    }

    /// Returns whether a pending draft needs explicit approval for automation.
    pub fn draft_requires_confirmation(&self, draft_id: Uuid) -> Result<bool, DesktopError> {
        self.list_drafts()?
            .into_iter()
            .find(|draft| draft.draft_id == draft_id)
            .map(|draft| draft.destructive)
            .ok_or_else(|| {
                DesktopError::Tool(
                    ToolError::new(
                        float_tools::ToolErrorCode::NotFound,
                        "The requested draft was not found.",
                    )
                    .with_detail("draft_id", serde_json::json!(draft_id)),
                )
            })
    }

    /// Returns the backend-neutral status shared with the audio host thread.
    pub fn backend_status(&self) -> Arc<Mutex<BackendStatusView>> {
        Arc::clone(&self.backend)
    }

    fn transport_view(&self, snapshot: &float_engine::EngineSnapshot) -> TransportView {
        self.transport_view_for_project(snapshot.project())
    }

    fn transport_view_for_project(&self, project: &Project) -> TransportView {
        let transport = self.service.transport();
        let position_sample = transport.position();
        let sample = SampleTime::new(i64::try_from(position_sample).unwrap_or(i64::MAX))
            .unwrap_or(SampleTime::ZERO);
        let position = project.meta().tempo_map().sample_to_beat(sample);
        let (bar, beat, tick) = project.meta().meter_map().bar_beat_tick_at(position);
        TransportView {
            playing: transport.is_playing(),
            plugin_state_capture_active: transport.plugin_state_capture_active(),
            position_sample,
            musical: MusicalPositionView { bar, beat, tick },
            loop_enabled: transport.loop_enabled(),
            loop_start: transport.loop_start(),
            loop_end: transport.loop_end(),
            note_chase_enabled: transport.note_chase_enabled(),
            metronome_enabled: transport.is_metronome_enabled(),
            metronome_volume: transport.metronome_volume(),
        }
    }

    /// Toggles the metronome state and updates its volume.
    pub fn set_metronome(&self, enabled: bool, volume: f32) -> Result<(), DesktopError> {
        let transport = self.service.transport();
        transport.set_metronome_enabled(enabled);
        transport.set_metronome_volume(volume);
        Ok(())
    }

    /// Exports MIDI from the current committed snapshot without advancing its revision.
    pub fn export_midi(
        &self,
        args: &float_media::MidiExportArgs,
        overwrite: bool,
    ) -> Result<float_media::MidiExportResult, DesktopError> {
        let (project, revision) = self.project_snapshot()?;
        // ProjectMeta has no display name. Use the user-facing document, not the working copy.
        let name = self
            .document_path()
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("Float DAW");
        float_media::export_midi(&project, name, revision, args, overwrite).map_err(|error| {
            use float_media::MidiExportError;
            let code = match error {
                MidiExportError::Write => float_tools::ToolErrorCode::PersistenceFailed,
                _ => float_tools::ToolErrorCode::Validation,
            };
            let reason = error.to_string();
            ToolError::new(code, &reason)
                .with_detail("reason", reason)
                .into()
        })
    }

    /// Spawns a background thread to export mixed-down or stemmed audio.
    pub fn export_audio<S: EventSink>(
        &self,
        app: S,
        config: ExportConfig,
    ) -> Result<(), DesktopError> {
        let progress_callback = Box::new(move |event: ExportProgress| {
            app.emit_event("float://export-progress", event);
        });
        self.service.export_audio(config, progress_callback)?;
        Ok(())
    }

    /// Cancels the active bounded streaming export, if any.
    pub fn cancel_export(&self) -> Result<bool, DesktopError> {
        Ok(self.service.cancel_export()?)
    }
}

/// Minimal semantic-layer data for the desktop existence check.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DesktopSemanticSummary {
    /// Whether an ML worker was available.
    pub semantic_available: bool,
    /// Similarity search summary.
    pub similarity: SemanticSearchResult,
    /// Proposal dispersion summary.
    pub diversification: SemanticDiversifyResult,
}

/// Context for the WebView and direct-RPC `apply_batch` entry and its confirmation retry.
///
/// A user edit such as a multi-note paste or quantize arrives as one Batch, so this entry uses the
/// same per-transaction and Undo budgets as the shared Production/Agent API (`float_tools`).
/// Permission, revision fencing, and all-or-nothing application stay with `CommandBus`.
pub(crate) fn ui_batch_context(permission: PermissionLevel, confirmed: bool) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        now_timestamp(),
        CommandPolicy::for_level(permission, float_tools::DEFAULT_MAX_BATCH_SIZE)
            .with_history_budget(float_tools::DEFAULT_MAX_HISTORY_SIZE),
    )
    .with_confirmation(confirmed)
}

fn user_context(permission: PermissionLevel, confirmed: bool) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        now_timestamp(),
        CommandPolicy::for_level(permission, MAX_UI_BATCH_SIZE),
    )
    .with_confirmation(confirmed)
}

pub(crate) fn now_timestamp() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    Timestamp::new(i64::try_from(millis).unwrap_or(i64::MAX))
}

fn newly_loaded_plugin_states(batch: &Batch) -> Vec<(InstanceId, float_core::StateBlobRef)> {
    let mut states = Vec::<(InstanceId, float_core::StateBlobRef)>::new();
    for command in &batch.commands {
        if let Command::LoadPluginPreset(load) = command {
            let state_ref = float_core::StateBlobRef {
                hash: load.preset_ref.clone(),
            };
            if let Some((_, existing)) = states
                .iter_mut()
                .find(|(instance, _)| *instance == load.instance)
            {
                // If a batch loads multiple presets into one instance, only its
                // final committed state is audible and eligible for capture.
                *existing = state_ref;
            } else {
                states.push((load.instance, state_ref));
            }
        }
    }
    states
}

fn bind_committed_plugin_states(
    states: Vec<(InstanceId, float_core::StateBlobRef)>,
    project: &Project,
) -> Vec<(float_core::PluginId, float_core::StateBlobRef)> {
    states
        .into_iter()
        .filter_map(|(instance, state_ref)| {
            project
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .find(|effect| effect.id() == instance)
                .map(|effect| (effect.plugin_id().clone(), state_ref))
        })
        .collect()
}

#[cfg(test)]
mod loaded_sound_capture_tests {
    use super::*;

    #[test]
    fn preset_loads_retain_the_exact_final_state_for_each_instance() {
        let instance = InstanceId::from_uuid(Uuid::new_v4());
        let other_instance = InstanceId::from_uuid(Uuid::new_v4());
        let batch = Batch::new(
            "Load captured sound",
            vec![
                Command::LoadPluginPreset(float_core::LoadPluginPreset {
                    instance,
                    preset_ref: "first-state-hash".into(),
                    clear_parameter_overrides: true,
                }),
                Command::LoadPluginPreset(float_core::LoadPluginPreset {
                    instance,
                    preset_ref: "final-state-hash".into(),
                    clear_parameter_overrides: true,
                }),
                Command::LoadPluginPreset(float_core::LoadPluginPreset {
                    instance: other_instance,
                    preset_ref: "other-state-hash".into(),
                    clear_parameter_overrides: true,
                }),
            ],
        );
        assert_eq!(
            newly_loaded_plugin_states(&batch),
            [
                (
                    instance,
                    float_core::StateBlobRef {
                        hash: "final-state-hash".into()
                    }
                ),
                (
                    other_instance,
                    float_core::StateBlobRef {
                        hash: "other-state-hash".into()
                    }
                )
            ]
        );
    }

    #[test]
    fn concurrent_preset_commit_does_not_replace_the_state_queued_for_capture() {
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let catalog = crate::plugin_catalog::PluginCatalogManager::default();
        let plugin_id = "vst3:0123456789ABCDEF0123456789ABCDEF";
        catalog.publish_test_catalog(vec![crate::plugin_catalog::PluginCatalogEntry {
            id: plugin_id.into(),
            backend: float_plugin::BackendKind::Vst3,
            support: float_plugin::BackendKind::Vst3.support_level(),
            name: "Unavailable fixture instrument".into(),
            role: float_plugin::PluginCapability::Instrument,
            available: true,
            availability_reason: None,
            enabled: true,
            bundle_path: None,
        }]);
        let booted = crate::boot::boot_legacy_fixture(
            &crate::boot::BootOptions {
                project_dir: directory.path().join("project"),
                force_new: true,
                app_version: "preset-capture-race-test".into(),
                config_dir: config_dir.clone(),
                work_root: directory.path().join("work"),
                audio: crate::runtime::AudioMode::Null,
                plugin_catalog: Some(catalog.clone()),
            },
            &crate::boot::NonInteractivePrompter {
                on_unclean: crate::boot::UncleanShutdownPolicy::Discard,
                on_backup: crate::boot::BackupPolicy::Abort,
            },
        )
        .unwrap();
        // The catalog watcher backfills the live project when it first sees the
        // published catalog. Let that pass finish on the still-empty project so it
        // cannot capture the states this test commits below.
        let watcher_deadline = Instant::now() + Duration::from_secs(10);
        while booted
            .facade
            .sound_capture
            .as_ref()
            .expect("sound capture worker")
            .catalog_signals_handled()
            == 0
        {
            assert!(
                Instant::now() < watcher_deadline,
                "catalog watcher did not handle the initial catalog signal"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let track = TrackId::from_uuid(Uuid::new_v4());
        let instance = InstanceId::from_uuid(Uuid::new_v4());
        booted
            .facade
            .apply_batch(Batch::new(
                "Insert fixture instrument",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Midi,
                        name: "Preset race fixture".into(),
                    }),
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: plugin_id.into(),
                        at: 0,
                    }),
                ],
            ))
            .unwrap();

        let first_state = b"first committed preset state";
        let first_ref =
            float_persist::store_plugin_state(booted.facade.project_dir(), first_state).unwrap();
        let first_batch = Batch::new(
            "Load first preset",
            vec![Command::LoadPluginPreset(float_core::LoadPluginPreset {
                instance,
                preset_ref: first_ref.hash.clone(),
                clear_parameter_overrides: false,
            })],
        );
        let (_, first_revision) = booted.facade.project_snapshot().unwrap();
        let (first_commit, first_snapshot) = booted
            .facade
            .service
            .apply_batch_and_snapshot(
                first_batch.clone(),
                Some(first_revision),
                user_context(PermissionLevel::ExecuteSafe, false),
            )
            .unwrap();
        assert_eq!(first_snapshot.revision(), first_commit.revision());
        let captured_from_first_commit = bind_committed_plugin_states(
            newly_loaded_plugin_states(&first_batch),
            first_snapshot.project(),
        );

        let second_state = b"second concurrent preset state";
        let second_ref =
            float_persist::store_plugin_state(booted.facade.project_dir(), second_state).unwrap();
        let second_batch = Batch::new(
            "Load second preset before first enqueue",
            vec![Command::LoadPluginPreset(float_core::LoadPluginPreset {
                instance,
                preset_ref: second_ref.hash.clone(),
                clear_parameter_overrides: false,
            })],
        );
        let (second_commit, second_snapshot) = booted
            .facade
            .service
            .apply_batch_and_snapshot(
                second_batch,
                None,
                user_context(PermissionLevel::ExecuteSafe, false),
            )
            .unwrap();
        assert_eq!(second_snapshot.revision(), second_commit.revision());
        assert!(
            booted
                .facade
                .service
                .apply_batch_and_snapshot(
                    Batch::new(
                        "Reject stale edit",
                        vec![Command::RenameTrack(float_core::RenameTrack {
                            track,
                            name: "must remain unchanged".into(),
                        })],
                    ),
                    Some(first_revision),
                    user_context(PermissionLevel::ExecuteSafe, false),
                )
                .is_err()
        );

        // Simulate the post-commit enqueue for the first operation after a later
        // preset has already replaced the same instance's project state_ref.
        let repeat_as_background_save = captured_from_first_commit.clone();
        booted.facade.learn_loaded_plugin_sounds_with_name(
            captured_from_first_commit,
            Some("Warm Lead".to_owned()),
        );
        let expected_hash = blake3::hash(first_state).to_hex().to_string();
        let deadline = Instant::now() + Duration::from_secs(10);
        let captured = loop {
            if let Some(captured) = crate::plugin_sound_library::list_captured_sounds(&config_dir)
                .into_iter()
                .find(|(manifest, _)| manifest.state_hash == expected_hash)
            {
                break captured;
            }
            assert!(
                Instant::now() < deadline,
                "first committed state was not captured; status={}",
                booted.facade.plugin_sound_capture_status()
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(
            crate::plugin_sound_library::read_state(&captured.1, &captured.0.state_hash).unwrap(),
            first_state
        );
        assert_eq!(captured.0.name, "Warm Lead");
        booted
            .facade
            .learn_loaded_plugin_sounds(repeat_as_background_save);
        let repeat_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = booted.facade.plugin_sound_capture_status();
            if status["pending"] == 0 && status["active"] == false {
                break;
            }
            assert!(
                Instant::now() < repeat_deadline,
                "background duplicate capture did not settle: {status}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let recaptured = crate::plugin_sound_library::list_captured_sounds(&config_dir)
            .into_iter()
            .find(|(manifest, _)| manifest.state_hash == expected_hash)
            .expect("named committed state remains captured");
        assert_eq!(recaptured.0.name, "Warm Lead");
        assert!(
            !crate::plugin_sound_library::list_captured_sounds(&config_dir)
                .iter()
                .any(|(manifest, _)| manifest.state_hash
                    == blake3::hash(second_state).to_hex().as_str())
        );
        booted.facade.shutdown_sound_capture();
        booted.runtime.close_session().unwrap();
    }

    #[test]
    fn catalog_publication_requeues_the_current_saved_plugin_state() {
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let catalog = crate::plugin_catalog::PluginCatalogManager::default();
        // Start from an already scanned, empty catalog so boot does not race a real
        // scan that publishes the built-in plug-ins before the assertion below.
        catalog.publish_test_catalog(Vec::new());
        let booted = crate::boot::boot_legacy_fixture(
            &crate::boot::BootOptions {
                project_dir: directory.path().join("project"),
                force_new: true,
                app_version: "sound-catalog-test".into(),
                config_dir: config_dir.clone(),
                work_root: directory.path().join("work"),
                audio: crate::runtime::AudioMode::Null,
                plugin_catalog: Some(catalog.clone()),
            },
            &crate::boot::NonInteractivePrompter {
                on_unclean: crate::boot::UncleanShutdownPolicy::Discard,
                on_backup: crate::boot::BackupPolicy::Abort,
            },
        )
        .unwrap();
        assert!(catalog.snapshot().plugins.is_empty());
        let plugin_id = "vst3:0123456789ABCDEF0123456789ABCDEF";
        let track = TrackId::from_uuid(uuid::Uuid::new_v4());
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let state = b"persisted plugin state after boot";
        let state_ref =
            float_persist::store_plugin_state(booted.facade.project_dir(), state).unwrap();
        booted
            .facade
            .apply_batch(Batch::new(
                "Prepare saved instrument state",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Midi,
                        name: "Saved instrument".into(),
                    }),
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: plugin_id.into(),
                        at: 0,
                    }),
                    Command::LoadPluginPreset(float_core::LoadPluginPreset {
                        instance,
                        preset_ref: state_ref.hash,
                        clear_parameter_overrides: true,
                    }),
                ],
            ))
            .unwrap();
        booted.facade.save_project().unwrap();
        assert!(crate::plugin_sound_library::list_captured_sounds(&config_dir).is_empty());
        // An unrelated unsaved edit must not make the already persisted state blob
        // ineligible for backfill when the catalog becomes usable.
        booted
            .facade
            .apply_batch(Batch::new(
                "Rename track while catalog scans",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track,
                    name: "Renamed saved instrument".into(),
                })],
            ))
            .unwrap();

        catalog.publish_test_catalog(vec![crate::plugin_catalog::PluginCatalogEntry {
            id: plugin_id.into(),
            backend: float_plugin::BackendKind::Vst3,
            support: float_plugin::BackendKind::Vst3.support_level(),
            name: "Unavailable fixture instrument".into(),
            role: float_plugin::PluginCapability::Instrument,
            available: true,
            availability_reason: None,
            enabled: true,
            bundle_path: None,
        }]);

        let deadline = Instant::now() + Duration::from_secs(10);
        let captured = loop {
            if let Some(captured) = crate::plugin_sound_library::list_captured_sounds(&config_dir)
                .into_iter()
                .find(|(manifest, _)| {
                    manifest.plugin_id == plugin_id
                        && manifest.state_hash == blake3::hash(state).to_hex().as_str()
                })
            {
                break captured;
            }
            assert!(
                Instant::now() < deadline,
                "catalog publication did not queue saved state; capture={}, saved={:?}, current={:?}, catalog={:?}",
                booted.facade.plugin_sound_capture_status(),
                booted.facade.saved_state.lock().unwrap().revision,
                booted.facade.service.snapshot().unwrap().revision().get(),
                catalog.snapshot().status.phase
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(
            crate::plugin_sound_library::read_state(&captured.1, &captured.0.state_hash).unwrap(),
            state
        );
        assert!(matches!(
            catalog.snapshot().status.phase,
            crate::plugin_catalog::PluginScanPhase::Ready
        ));
        booted.facade.shutdown_sound_capture();
        let deadline = Instant::now() + Duration::from_secs(2);
        while catalog.subscriber_count_for_test() != 0 {
            assert!(
                Instant::now() < deadline,
                "catalog watcher retained its subscription after cancellation"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        booted.runtime.close_session().unwrap();
    }
}

fn sound_catalog_watch(
    subscription: crate::plugin_catalog::PluginCatalogSubscription,
    worker_weak: std::sync::Weak<crate::sound_capture::SoundCaptureWorker>,
    service: std::sync::Weak<EngineServiceThread>,
    project_dir: PathBuf,
) {
    let Some(worker) = worker_weak.upgrade() else {
        return;
    };
    if worker.is_cancelled() {
        return;
    }
    worker.retry_pending_native();
    drop(worker);
    loop {
        let Some(worker) = worker_weak.upgrade() else {
            return;
        };
        if worker.is_cancelled() {
            return;
        }
        drop(worker);
        match subscription.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(()) => {
                let Some(snapshot) = subscription.latest_snapshot() else {
                    return;
                };
                let Some(worker) = worker_weak.upgrade() else {
                    return;
                };
                if worker.is_cancelled() {
                    return;
                }
                worker.retry_pending_native();
                let has_usable_instrument = snapshot.plugins.iter().any(|entry| {
                    entry.available
                        && entry.enabled
                        && entry.role == float_plugin::PluginCapability::Instrument
                        && matches!(
                            entry.backend,
                            float_plugin::BackendKind::Vst3 | float_plugin::BackendKind::Au
                        )
                });
                if has_usable_instrument {
                    let Some(service) = service.upgrade() else {
                        return;
                    };
                    if let Ok(snapshot) = service.snapshot() {
                        worker.enqueue(project_dir.clone(), snapshot.project());
                    }
                }
                #[cfg(test)]
                worker.note_catalog_signal_handled();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn batch_is_destructive(batch: &Batch) -> bool {
    batch.commands.iter().any(|command| {
        command_capability(command.kind()).permission_class() == PermissionClass::Destructive
    })
}

fn summarize_diff(diff: &float_core::StructuredDiff) -> DiffSummary {
    DiffSummary {
        change_count: diff.changes().len(),
        affected_entities: diff.impact().affected_entities(),
        destructive_effects: diff.impact().destructive_effects(),
        operations: diff
            .changes()
            .iter()
            .map(|change| change.operation)
            .collect(),
    }
}

/// Progress event emitted during asynchronous media import.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportProgress {
    /// Unique ID for the import job.
    pub job_id: String,
    /// Base name of the file being imported.
    pub file_name: String,
    /// Stage of the import process: "validate", "decode", "write_proxy", "publish", "peaks", "done", "failed", "cancelled".
    pub stage: String,
    /// Completion progress from 0.0 to 1.0.
    pub progress: f32,
    /// Error message, if the import failed.
    pub error: Option<String>,
    /// Public classification when graph activation refused the import before commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_error: Option<ToolError>,
    /// Undo/revision identity when the import committed successfully.
    pub completion: Option<ImportCompletionMetadata>,
}

/// Identifies the exact edit made by a completed import job.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportCompletionMetadata {
    /// History entry that can be undone.
    pub history_entry_id: u64,
    /// Project revision before the import.
    pub before_revision: u64,
    /// Project revision after the import.
    pub after_revision: u64,
}

/// Bookkeeping for one import worker.
///
/// The manager owns the `JoinHandle` and the worker owns neither the handle nor a reference to
/// the manager. That asymmetry is deliberate: when a worker held `Arc<ImportManager>`, the
/// manager's refcount could never reach zero while any import was running, so shutdown never
/// ran and threads were left detached at process exit.
struct ImportJobRecord {
    #[allow(dead_code)]
    file_name: String,
    cancel: Arc<AtomicBool>,
    commit_gate: Arc<Mutex<()>>,
    /// Set by the worker as its very last action, so the manager can reap without joining.
    finished: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

#[derive(Clone)]
struct ImportCommitControl {
    cancel: Arc<AtomicBool>,
    gate: Arc<Mutex<()>>,
}

impl ImportCommitControl {
    fn run_commit<T>(
        &self,
        commit: impl FnOnce() -> Result<T, DesktopError>,
    ) -> Result<T, DesktopError> {
        let _gate = self.gate.lock().map_err(|_| DesktopError::StateLock)?;
        if self.cancel.load(Ordering::SeqCst) {
            return Err(DesktopError::Cancelled);
        }
        commit()
    }

    fn request_cancel(&self) {
        let _gate = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.cancel.store(true, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct ImportManagerState {
    jobs: HashMap<String, ImportJobRecord>,
    /// Once set, no new job may be registered: the runtime is tearing down or handing the
    /// project off, and late work must not attach itself to a project that is going away.
    shutting_down: bool,
    /// Runtime teardown is permanent; a stale handoff callback cannot reopen admission.
    terminal_shutdown: bool,
}

/// Tracks active import jobs, cancels them promptly, and guarantees they are joined.
pub struct ImportManager {
    state: Mutex<ImportManagerState>,
    state_changed: Condvar,
    lifecycle: Mutex<()>,
}

struct InlineImportPermit {
    manager: Arc<ImportManager>,
    job_id: String,
}

impl Drop for InlineImportPermit {
    fn drop(&mut self) {
        self.manager.abandon_pending(&self.job_id);
    }
}

impl ImportManager {
    /// Creates a new empty import manager.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ImportManagerState::default()),
            state_changed: Condvar::new(),
            lifecycle: Mutex::new(()),
        }
    }

    /// Records a job before its worker is spawned.
    ///
    /// Registering first closes the window where a fast job (a cache hit finishes in
    /// milliseconds) completed and tried to deregister itself before the registration landed,
    /// leaving a phantom entry that was never cleaned up and could never be cancelled.
    ///
    /// Returns `false` when shutting down or when the ID belongs to an accepted active job.
    pub fn register_pending(
        &self,
        job_id: String,
        file_name: String,
        cancel: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
    ) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.shutting_down {
            return false;
        }
        Self::reap_locked(&mut state);
        if state.jobs.contains_key(&job_id) {
            return false;
        }
        state.jobs.insert(
            job_id,
            ImportJobRecord {
                file_name,
                cancel,
                commit_gate: Arc::new(Mutex::new(())),
                finished,
                handle: None,
            },
        );
        true
    }

    /// Attaches the worker's join handle to an already-registered job.
    pub fn attach_handle(&self, job_id: &str, handle: JoinHandle<()>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        match state.jobs.get_mut(job_id) {
            Some(record) => record.handle = Some(handle),
            // The job was already reaped (it finished between spawn and attach). Join here so
            // the thread is never left detached.
            None => {
                drop(state);
                let _ = handle.join();
            }
        }
        self.state_changed.notify_all();
    }

    /// Drops a registration whose worker was never spawned.
    pub fn abandon_pending(&self, job_id: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.jobs.remove(job_id);
            self.state_changed.notify_all();
        }
    }

    /// Requests cancellation of one job.
    ///
    /// This never joins the worker. It may wait for the short commit section so cancellation
    /// and the project commit have one ordering: either cancellation wins before commit, or the
    /// caller observes that the commit has completed and can use its history metadata.
    pub fn cancel(&self, job_id: &str) {
        if let Ok(mut state) = self.state.lock() {
            if let Some(record) = state.jobs.get(job_id) {
                ImportCommitControl {
                    cancel: Arc::clone(&record.cancel),
                    gate: Arc::clone(&record.commit_gate),
                }
                .request_cancel();
            }
            Self::reap_locked(&mut state);
        }
    }

    fn commit_control(&self, job_id: &str) -> Option<ImportCommitControl> {
        let state = self.state.lock().ok()?;
        let record = state.jobs.get(job_id)?;
        Some(ImportCommitControl {
            cancel: Arc::clone(&record.cancel),
            gate: Arc::clone(&record.commit_gate),
        })
    }

    /// Returns the number of jobs the manager is still tracking (test/diagnostic hook).
    pub fn active_job_count(&self) -> usize {
        let Ok(mut state) = self.state.lock() else {
            return 0;
        };
        Self::reap_locked(&mut state);
        state.jobs.len()
    }

    /// Joins and removes every worker that has already signalled completion.
    fn reap_locked(state: &mut ImportManagerState) {
        let finished_ids: Vec<String> = state
            .jobs
            .iter()
            .filter(|(_, record)| record.finished.load(Ordering::SeqCst) && record.handle.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        for id in finished_ids {
            if let Some(mut record) = state.jobs.remove(&id)
                && let Some(handle) = record.handle.take()
            {
                // The worker has already set `finished`, so this join returns promptly.
                let _ = handle.join();
            }
        }
    }

    /// Cancels every active job and joins every worker thread.
    ///
    /// After this returns, no import worker is running and none can start, so the caller may
    /// safely tear down or hand off the project the workers were writing into.
    pub fn shutdown(&self) {
        self.close_admission_and_drain(true);
    }

    fn pause_for_handoff(&self) {
        self.close_admission_and_drain(false);
    }

    fn close_admission_and_drain(&self, terminal: bool) {
        let _lifecycle = self
            .lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            state.shutting_down = true;
            state.terminal_shutdown |= terminal;
            for record in state.jobs.values() {
                ImportCommitControl {
                    cancel: Arc::clone(&record.cancel),
                    gate: Arc::clone(&record.commit_gate),
                }
                .request_cancel();
            }
        }
        loop {
            let handles = {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                while !state.jobs.is_empty()
                    && state.jobs.values().all(|record| record.handle.is_none())
                {
                    // An admitted synchronous writer removes its registration on return. An
                    // asynchronous start attaches its handle or abandons its registration.
                    state = self
                        .state_changed
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                if state.jobs.is_empty() {
                    break;
                }
                let ids = state
                    .jobs
                    .iter()
                    .filter(|(_, record)| record.handle.is_some())
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>();
                ids.into_iter()
                    .filter_map(|id| {
                        state
                            .jobs
                            .remove(&id)
                            .and_then(|mut record| record.handle.take())
                    })
                    .collect::<Vec<_>>()
            };
            // Join outside the registry lock, including workers attached after shutdown began.
            for handle in handles {
                let _ = handle.join();
            }
        }
    }

    fn resume(&self) -> bool {
        let _lifecycle = self
            .lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(mut state) = self.state.lock()
            && !state.terminal_shutdown
        {
            state.shutting_down = false;
            return true;
        }
        false
    }
}

impl Default for ImportManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ImportManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod import_handoff_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn terminal_shutdown_cannot_be_reopened_by_handoff_resume() {
        let manager = ImportManager::new();
        manager.shutdown();
        manager.resume();
        let reopened = manager.register_pending(
            "late".into(),
            "late.wav".into(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        if reopened {
            manager.abandon_pending("late");
        }
        assert!(
            !reopened,
            "a stale handoff thaw reopened a terminally stopped writer registry"
        );
    }

    #[test]
    fn duplicate_active_job_id_cannot_replace_an_accepted_registration() {
        let manager = ImportManager::new();
        let original_cancel = Arc::new(AtomicBool::new(false));
        assert!(manager.register_pending(
            "same-id".into(),
            "first.wav".into(),
            original_cancel.clone(),
            Arc::new(AtomicBool::new(false))
        ));
        let duplicate_admitted = manager.register_pending(
            "same-id".into(),
            "second.wav".into(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        manager.cancel("same-id");
        let original_was_cancelled = original_cancel.load(Ordering::SeqCst);
        manager.abandon_pending("same-id");
        assert!(
            !duplicate_admitted,
            "a caller replaced a running import with the same job ID"
        );
        assert!(
            original_was_cancelled,
            "the original accepted job lost its cancellation and shutdown registration"
        );
    }

    #[test]
    fn import_cancel_and_commit_share_one_linearization_gate() {
        let manager = Arc::new(ImportManager::new());
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(manager.register_pending(
            "commit-race".into(),
            "fixture.wav".into(),
            cancel.clone(),
            Arc::new(AtomicBool::new(false)),
        ));
        let control = manager.commit_control("commit-race").unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let committed = Arc::new(AtomicBool::new(false));
        let committed_by_worker = committed.clone();
        let worker = std::thread::spawn(move || {
            control.run_commit(|| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                committed_by_worker.store(true, Ordering::SeqCst);
                Ok(())
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let cancel_manager = manager.clone();
        let (cancel_started_tx, cancel_started_rx) = std::sync::mpsc::channel();
        let (cancelled_tx, cancelled_rx) = std::sync::mpsc::channel();
        let canceller = std::thread::spawn(move || {
            cancel_started_tx.send(()).unwrap();
            cancel_manager.cancel("commit-race");
            cancelled_tx.send(()).unwrap();
        });
        cancel_started_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert!(
            cancelled_rx
                .recv_timeout(Duration::from_millis(30))
                .is_err()
        );
        release_tx.send(()).unwrap();
        worker.join().unwrap().unwrap();
        cancelled_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        canceller.join().unwrap();
        assert!(committed.load(Ordering::SeqCst));
        assert!(cancel.load(Ordering::SeqCst));

        manager.abandon_pending("commit-race");
        assert!(manager.register_pending(
            "cancel-first".into(),
            "fixture.wav".into(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        ));
        manager.cancel("cancel-first");
        let control = manager.commit_control("cancel-first").unwrap();
        let committed = AtomicBool::new(false);
        assert!(matches!(
            control.run_commit(|| {
                committed.store(true, Ordering::SeqCst);
                Ok(())
            }),
            Err(DesktopError::Cancelled)
        ));
        assert!(!committed.load(Ordering::SeqCst));
        manager.abandon_pending("cancel-first");
    }

    #[test]
    fn shutdown_waits_for_accepted_registration_before_handle_attachment() {
        let manager = Arc::new(ImportManager::new());
        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        assert!(manager.register_pending(
            "accepted".into(),
            "fixture.wav".into(),
            cancel.clone(),
            finished.clone()
        ));
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            release_rx.recv().unwrap();
            finished.store(true, Ordering::SeqCst);
        });
        let shutdown_manager = manager.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let shutdown = std::thread::spawn(move || {
            shutdown_manager.shutdown();
            done_tx.send(()).unwrap();
        });
        while !cancel.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        let returned_before_attach = done_rx.recv_timeout(Duration::from_millis(30)).is_ok();
        let attach_manager = manager.clone();
        let attach = std::thread::spawn(move || attach_manager.attach_handle("accepted", worker));
        release_tx.send(()).unwrap();
        attach.join().unwrap();
        if !returned_before_attach {
            done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        shutdown.join().unwrap();
        assert!(
            !returned_before_attach,
            "shutdown released an accepted worker before its handle was attached"
        );
    }

    #[test]
    fn handoff_pause_waits_for_synchronous_writer_and_resume_reopens_admission() {
        let manager = Arc::new(ImportManager::new());
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(manager.register_pending(
            "inline".into(),
            "fixture.wav".into(),
            cancel.clone(),
            Arc::new(AtomicBool::new(false))
        ));
        let shutdown_manager = manager.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let shutdown = std::thread::spawn(move || {
            shutdown_manager.pause_for_handoff();
            done_tx.send(()).unwrap();
        });
        while !cancel.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        assert!(done_rx.recv_timeout(Duration::from_millis(30)).is_err());
        manager.abandon_pending("inline");
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        shutdown.join().unwrap();
        assert!(!manager.register_pending(
            "blocked".into(),
            "fixture.wav".into(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false))
        ));
        manager.resume();
        assert!(manager.register_pending(
            "recovered".into(),
            "fixture.wav".into(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false))
        ));
        manager.abandon_pending("recovered");
    }
}

/// Relays cancellation and real decode/resample progress from `float-media` to the frontend.
struct ImportJobObserver<F: Fn(&str, f32) + Sync> {
    cancel: Arc<AtomicBool>,
    emit: F,
}

impl<F: Fn(&str, f32) + Sync> float_media::ImportObserver for ImportJobObserver<F> {
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn progress(&self, stage: float_media::ImportStage, fraction: f32) {
        // Each stage owns a slice of the 0..1 bar. The fractions come from actual work done
        // (frames decoded, input frames consumed), not from a fixed number emitted before the
        // work starts.
        let (name, base, span) = match stage {
            float_media::ImportStage::Read => ("read", 0.00, 0.05),
            float_media::ImportStage::Decode => ("decode", 0.05, 0.45),
            float_media::ImportStage::Resample => ("resample", 0.50, 0.25),
            float_media::ImportStage::WriteProxy => ("write_proxy", 0.75, 0.05),
        };
        (self.emit)(name, base + span * fraction.clamp(0.0, 1.0));
    }
}

#[allow(clippy::too_many_arguments)]
fn run_import_job<S, F>(
    app: S,
    service: Arc<EngineServiceThread>,
    project_dir: PathBuf,
    source: PathBuf,
    job_id: String,
    context: ApplyContext,
    expected_revision: Option<ProjectRevision>,
    cancel: Arc<AtomicBool>,
    commit_control: ImportCommitControl,
    finished: Arc<AtomicBool>,
    build_batch: F,
) where
    S: EventSink,
    F: FnOnce(&float_media::ImportedMedia, i64) -> Result<Batch, DesktopError> + Send + 'static,
{
    let file_name = source
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();

    let emit_progress = {
        let app = app.clone();
        let job_id = job_id.clone();
        let file_name = file_name.clone();
        move |stage: &str,
              progress: f32,
              failure: Option<&DesktopError>,
              completion: Option<ImportCompletionMetadata>| {
            let tool_error = failure.and_then(DesktopError::graph_activation_refusal);
            // Import events also reach RPC subscribers. Never copy arbitrary Error::Display
            // text (e.g. paths from media I/O or replies from a plug-in) into the wire payload.
            let error = failure.map(|failure| {
                if let Some(refusal) = &tool_error {
                    return refusal.message().to_owned();
                }
                match failure {
                    DesktopError::Service(EngineServiceThreadError::Service(
                        float_engine::EngineServiceError::Command(
                            float_core::CommandError::StaleDraft { .. },
                        ),
                    )) => "The project revision changed before the import committed.".into(),
                    _ => "Import failed.".into(),
                }
            });
            app.emit_event(
                "float://import-progress",
                ImportProgress {
                    job_id: job_id.clone(),
                    file_name: file_name.clone(),
                    stage: stage.to_owned(),
                    progress,
                    error,
                    tool_error,
                    completion,
                },
            );
        }
    };

    let timing_enabled = std::env::var("FLOAT_IMPORT_TIMING").is_ok_and(|v| v == "1");
    let start_time = std::time::Instant::now();
    let mut timing_import = std::time::Duration::ZERO;
    let mut timing_publish = std::time::Duration::ZERO;
    let mut timing_peaks = std::time::Duration::ZERO;
    let mut proxy_reused = false;
    let mut peaks_installed = false;

    let result = (|| -> Result<ImportCompletionMetadata, DesktopError> {
        if cancel.load(Ordering::SeqCst) {
            return Err(DesktopError::Cancelled);
        }

        emit_progress("validate", 0.0, None, None);

        let snapshot = service.snapshot()?;
        let sample_rate = snapshot.project().meta().sample_rate();
        let importer = MediaImportService::new(&project_dir, sample_rate);
        let media_id = MediaId::from_uuid(Uuid::new_v4());

        let observer = ImportJobObserver {
            cancel: Arc::clone(&cancel),
            emit: {
                let emit_progress = emit_progress.clone();
                move |stage: &str, progress: f32| emit_progress(stage, progress, None, None)
            },
        };

        // Decode/resample/proxy-write all report progress and honour cancellation from inside
        // float-media. Any abort happens before an artifact is published, so a cancelled import
        // leaves no partial file and never touches an existing content-addressed one.
        let import_start = std::time::Instant::now();
        let imported = importer
            .import_wav_observed_revertible(
                &source,
                media_id,
                float_media::ImportOwnership::CopyOriginal,
                &observer,
            )
            .map_err(|error| match error {
                float_media::MediaError::Cancelled => DesktopError::Cancelled,
                other => DesktopError::Media(other),
            })?;
        timing_import = import_start.elapsed();

        let hash = imported.asset().hash().to_owned();
        proxy_reused = imported.provenance() == float_media::ProxyProvenance::Reused;

        let frames =
            i64::try_from(imported.buffer().frames()).map_err(|_| DesktopError::MediaTooLong)?;

        // Avoid building the batch when cancellation is already known. The commit gate below
        // repeats this check while holding the same lock used by cancel_import.
        if cancel.load(Ordering::SeqCst) {
            return Err(DesktopError::Cancelled);
        }

        emit_progress("publish", 0.80, None, None);
        let batch = build_batch(&imported, frames)?;
        let publish_start = std::time::Instant::now();
        // A failed commit must stop the job: building and installing peaks for media that was
        // never added to the project publishes waveforms for a clip that does not exist.
        let committed = commit_control.run_commit(|| {
            let result = if let Some(expected_revision) = expected_revision {
                service.apply_imported_media_many_at_revision(
                    vec![imported.clone()],
                    batch,
                    expected_revision,
                    context,
                )
            } else {
                service.apply_imported_media(imported.clone(), batch, context)
            };
            result.map_err(DesktopError::from)
        })?;
        imported.retain_artifacts();
        let completion = ImportCompletionMetadata {
            history_entry_id: committed.history_entry().get(),
            before_revision: committed.base_revision().get(),
            after_revision: committed.revision().get(),
        };
        timing_publish = publish_start.elapsed();

        // Peak generation is best-effort refinement of an already-committed clip. A cancel
        // here only skips the refinement; it does not undo the commit.
        if imported.peaks().is_none() {
            emit_progress("peaks", 0.90, None, None);
            if cancel.load(Ordering::SeqCst) {
                return Ok(completion);
            }

            let peaks_start = std::time::Instant::now();
            let pyramid = float_media::PeakPyramid::build(imported.buffer());
            let peaks_path = float_media::peaks_cache_path(&project_dir, &hash, sample_rate);
            let _ = pyramid.save(&peaks_path);
            timing_peaks = peaks_start.elapsed();

            if cancel.load(Ordering::SeqCst) {
                return Ok(completion);
            }

            // The engine rejects the install if the user undid the import or closed the
            // project while peaks were building.
            peaks_installed = service.register_peaks(media_id, pyramid).unwrap_or(false);
        } else {
            peaks_installed = true;
        }

        Ok(completion)
    })();

    if timing_enabled {
        eprintln!(
            "FLOAT_IMPORT_TIMING: file={file_name}, total={:?}, import(decode+resample+proxy)={timing_import:?}, publish/commit={timing_publish:?}, peaks={timing_peaks:?}, proxy_reused={proxy_reused}, peaks_installed={peaks_installed}",
            start_time.elapsed(),
        );
    }

    match result {
        Ok(completion) => emit_progress("done", 1.0, None, Some(completion)),
        Err(DesktopError::Cancelled) => emit_progress("cancelled", 1.0, None, None),
        Err(error) => emit_progress("failed", 1.0, Some(&error), None),
    }

    // Must be the last statement: the manager reaps and joins this thread once the flag is set.
    finished.store(true, Ordering::SeqCst);
}

/// One committed, instance-scoped parameter shown in a detached editor.
#[derive(Clone, Debug, Serialize)]
pub struct PluginEditorParameter {
    /// Provider parameter identifier accepted by CommandBus.
    pub id: String,
    /// Human-readable parameter name.
    pub name: String,
    /// Display unit.
    pub unit: String,
    /// Minimum accepted value.
    pub minimum: f64,
    /// Maximum accepted value.
    pub maximum: f64,
    /// Initial value when the project has no override.
    pub default_value: f64,
    /// Committed value.
    pub value: f64,
}

/// Small coherent projection for a detached plugin editor.
#[derive(Clone, Debug, Serialize)]
pub struct PluginEditorState {
    /// Runtime generation used to invalidate cached metadata after a retry.
    pub graph_generation: u64,
    /// Stable instance identifier.
    pub instance_id: float_core::InstanceId,
    /// Processor name.
    pub name: String,
    /// Backend-qualified processor identifier.
    pub plugin_id: float_core::PluginId,
    /// Whether this processor is enabled.
    pub enabled: bool,
    /// Revision of every project-derived field in this response.
    pub revision: u64,
    /// Project sample rate used by the live plug-in graph.
    pub sample_rate: u32,
    /// Editable parameters for this instance only.
    pub parameters: Vec<PluginEditorParameter>,
    /// Inclusive MIDI note bounds of the modelled instrument, when defined.
    pub note_range: Option<[u8; 2]>,
    /// ADR-0090: media this instance plays, one entry per pad or zone.
    pub media_slots: Vec<Option<PluginEditorMediaSlot>>,
    /// Only the owning drum track’s MIDI and the timebase needed to show it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drum_track: Option<DrumEditorTrack>,
}

/// Read-only MIDI projection scoped to the track containing Float Drums.
#[derive(Clone, Debug, Serialize)]
pub struct DrumEditorTrack {
    /// MIDI clips on the owning track.
    pub clips: Vec<float_core::Clip>,
    /// Project markers for the section label.
    pub markers: Vec<float_core::Marker>,
    /// Canonical tempo segments.
    pub tempo_changes: Vec<float_core::TempoSegment>,
    /// Canonical meter segments.
    pub meter_segments: Vec<float_core::MeterSegment>,
}

/// One filled media slot of a sample-playing instrument, as an editor sees it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PluginEditorMediaSlot {
    /// Pool asset the slot plays.
    pub media_id: float_core::MediaId,
    /// File name for display, without directories.
    pub name: String,
}

/// Returns the provider-defined plug-in id of one instance, or an empty string
/// when the project holds no such instance.
///
/// Used to pick the parameter set a media assignment carries: what a slot means
/// is the instrument's business, not the loader's.
fn instance_plugin_id(
    snapshot: &float_engine::EngineSnapshot,
    instance: float_core::InstanceId,
) -> String {
    snapshot
        .project()
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .find(|effect| effect.id() == instance)
        .map(|effect| effect.plugin_id().id.clone())
        .unwrap_or_default()
}

/// Names a pool asset for display: the original file name when the project kept
/// one, and the proxy's otherwise.
fn media_display_name(asset: &float_core::MediaAsset) -> String {
    if let Some(name) = asset.display_name() {
        return name.to_owned();
    }
    // Imports before ADR-0090 recorded no name, and both refs are content
    // hashes, so a short prefix is the most honest fallback available.
    let reference = asset.original_ref().unwrap_or_else(|| asset.proxy_ref());
    let stem = std::path::Path::new(reference)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(reference);
    stem.chars().take(8).collect()
}

/// Highest analyzer frequency sent to an editor; bins above it are not drawable.
const EDITOR_SPECTRUM_MAX_HZ: f32 = 20_000.0;

/// Live metering for one detached built-in device editor.
///
/// Every level is optional: hosted processors, instances missing from the live
/// graph and non-dynamics devices simply omit what they cannot measure.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PluginEditorMeters {
    /// Stable instance identifier.
    pub instance_id: float_core::InstanceId,
    /// Frames processed so far; an unchanged value means the display is idle.
    pub processed_frames: u64,
    /// Strongest input sample since the previous editor read, in dBFS.
    pub input_peak_db: Option<f32>,
    /// Strongest output sample since the previous editor read, in dBFS.
    pub output_peak_db: Option<f32>,
    /// Positive gain reduction in dB for compressor, limiter and gate devices.
    pub gain_reduction_db: Option<f32>,
    /// Pre/post analyzer data for spectral devices.
    pub spectrum: Option<PluginEditorSpectrum>,
    /// Pad and stereo output levels, present only on live Float Drums.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drum_peaks: Option<float_engine::DrumPeakLevels>,
    /// Current transport sample, independent of plug-in activity.
    pub position_sample: u64,
}

/// Compact pre/post spectrum, rounded to 0.1 dB and truncated at 20 kHz.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PluginEditorSpectrum {
    /// Frequency spacing between adjacent bins, starting at DC.
    pub bin_hz: f32,
    /// Input magnitudes in dBFS.
    pub input_db: Vec<f32>,
    /// Output magnitudes in dBFS.
    pub output_db: Vec<f32>,
}

fn compact_spectrum(spectrum: &float_engine::MasterSpectrumSnapshot) -> Vec<f32> {
    let bins = ((EDITOR_SPECTRUM_MAX_HZ / spectrum.bin_hz.max(f32::EPSILON)).ceil() as usize + 1)
        .min(spectrum.magnitudes_db.len());
    spectrum.magnitudes_db[..bins]
        .iter()
        .map(|db| (db * 10.0).round() / 10.0)
        .collect()
}

impl DesktopFacade {
    /// Reads live meters for one instance without disturbing mixer gain-reduction meters.
    pub fn plugin_editor_meters(
        &self,
        instance: float_core::InstanceId,
    ) -> Result<PluginEditorMeters, String> {
        // Resolve the instance first so a removed editor target reports "not found".
        if !self.plugin_instance_exists(instance)? {
            return Err("plugin instance not found".to_owned());
        }
        let snapshot = self
            .service
            .query_instance_meters(instance)
            .map_err(|e| e.to_string())?;
        let position_sample = self.service.transport().position();
        let Some(snapshot) = snapshot else {
            return Ok(PluginEditorMeters {
                instance_id: instance,
                processed_frames: 0,
                input_peak_db: None,
                output_peak_db: None,
                gain_reduction_db: None,
                spectrum: None,
                drum_peaks: None,
                position_sample,
            });
        };
        let spectrum = snapshot
            .output_spectrum
            .as_ref()
            .map(|output| PluginEditorSpectrum {
                bin_hz: output.bin_hz,
                input_db: snapshot
                    .input_spectrum
                    .as_ref()
                    .map_or_else(Vec::new, compact_spectrum),
                output_db: compact_spectrum(output),
            });
        Ok(PluginEditorMeters {
            instance_id: instance,
            processed_frames: snapshot.processed_frames,
            input_peak_db: Some(snapshot.input_peak_db),
            output_peak_db: Some(snapshot.output_peak_db),
            gain_reduction_db: snapshot.gain_reduction_db,
            spectrum,
            drum_peaks: snapshot.drum_peaks,
            position_sample,
        })
    }

    /// Auditions a built-in parameter mid-gesture without touching project state.
    ///
    /// Returns `Ok(false)` when the engine refuses the preview (hosted processor,
    /// latency-changing or automated parameter, out-of-range value); the gesture's
    /// final commit still goes through `set_plugin_editor_parameters`.
    pub fn preview_plugin_editor_parameter(
        &self,
        instance: float_core::InstanceId,
        param_id: String,
        value: f64,
    ) -> Result<bool, String> {
        self.service
            .preview_effect_parameter(instance, param_id, value)
            .map_err(|e| e.to_string())
    }

    /// Plays one note on a built-in instrument for audition.
    ///
    /// A velocity of zero releases the note. Nothing reaches the project, so an
    /// audition costs no revision, history entry or graph publish.
    pub fn trigger_instrument_note(
        &self,
        instance: float_core::InstanceId,
        note: u8,
        velocity: u8,
    ) -> Result<bool, String> {
        self.service
            .trigger_instrument_note(instance, note, velocity)
            .map_err(|e| e.to_string())
    }

    /// Identifies the owning track and one-based insert slot for an editor window.
    pub fn plugin_editor_location(
        &self,
        instance: float_core::InstanceId,
    ) -> Result<(String, usize), String> {
        let snapshot = self
            .service
            .snapshot()
            .map_err(|_| "plugin editor location unavailable".to_owned())?;
        snapshot
            .project()
            .tracks()
            .iter()
            .find_map(|track| {
                track
                    .chain()
                    .iter()
                    .position(|effect| effect.id() == instance)
                    .map(|slot| (track.name().to_owned(), slot + 1))
            })
            .ok_or_else(|| "plugin instance not found".to_owned())
    }

    /// Returns the live native editor handle, if this is an available foreign processor.
    pub fn native_plugin_editor(
        &self,
        instance: float_core::InstanceId,
    ) -> Result<Option<float_engine::NativePluginEditor>, String> {
        self.service
            .native_plugin_editor(instance)
            .map_err(|e| e.to_string())
    }

    /// Checks editor lifetime without formatting every hosted parameter.
    pub fn plugin_instance_exists(&self, instance: float_core::InstanceId) -> Result<bool, String> {
        self.plugin_instance_revision(instance)
            .map(|state| state.exists)
    }

    /// Reads a cheap coherent revision/existence pair for editor polling.
    pub fn plugin_instance_revision(
        &self,
        instance: float_core::InstanceId,
    ) -> Result<float_engine::PluginInstanceRevision, String> {
        self.service
            .query_plugin_instance_revision(instance)
            .map_err(|e| e.to_string())
    }

    /// Returns no payload when both committed state and the live graph are unchanged.
    pub fn plugin_editor_state_if_changed(
        &self,
        instance: float_core::InstanceId,
        known_revision: Option<u64>,
        known_generation: Option<u64>,
    ) -> Result<Option<PluginEditorState>, String> {
        if known_revision.is_some() && known_generation.is_some() {
            let current = self.plugin_instance_revision(instance)?;
            if !current.exists {
                return Err("plugin instance not found".to_owned());
            }
            if known_revision == Some(current.revision.get())
                && known_generation == Some(current.graph_generation)
            {
                return Ok(None);
            }
        }
        self.plugin_editor_state(instance).map(Some)
    }

    /// Reads one instance from one immutable engine snapshot.
    /// Returns only explicit committed parameter overrides, never metadata defaults.
    pub fn committed_plugin_parameter_overrides(
        &self,
        instance: float_core::InstanceId,
    ) -> Result<
        (
            float_core::PluginBackendKind,
            u64,
            std::collections::BTreeMap<String, f64>,
        ),
        String,
    > {
        let snapshot = self.service.snapshot().map_err(|error| error.to_string())?;
        let effect = snapshot
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instance)
            .ok_or_else(|| "plugin instance not found".to_owned())?;
        Ok((
            effect.plugin_id().backend,
            snapshot.revision().get(),
            effect.params().clone(),
        ))
    }

    /// Reads one instance from one immutable engine snapshot.
    pub fn plugin_editor_state(
        &self,
        instance: float_core::InstanceId,
    ) -> Result<PluginEditorState, String> {
        let snapshot = self.service.snapshot().map_err(|e| e.to_string())?;
        self.plugin_editor_state_from_snapshot(&snapshot, instance)
    }

    /// Reads editor state and its parameter-specific fence in one Service operation.
    pub fn plugin_editor_gesture_context(
        &self,
        instance: float_core::InstanceId,
        parameter: String,
        expected_processor: &float_engine::NativePluginEditor,
    ) -> Result<(PluginEditorState, float_engine::PluginEditorGestureFence), String> {
        let context = self
            .service
            .plugin_editor_gesture_context(instance, parameter.clone(), expected_processor.clone())
            .map_err(|error| error.to_string())?;
        let state = self.plugin_editor_state_from_snapshot(&context.snapshot, instance)?;
        if !state.parameters.iter().any(|item| item.id == parameter) {
            return Err("plugin parameter not found".to_owned());
        }
        Ok((state, context.fence))
    }

    /// Commits one parameter gesture using the Service-issued per-parameter fence.
    pub fn commit_plugin_editor_gesture(
        &self,
        fence: float_engine::PluginEditorGestureFence,
        value: f64,
    ) -> Result<PluginEditorState, String> {
        let instance = fence.instance();
        self.service
            .commit_plugin_editor_gesture(
                fence,
                value,
                user_context(PermissionLevel::ExecuteSafe, false).with_source(ActionSource::Ui),
            )
            .map_err(|error| error.to_string())?;
        // The commit was serialized with token validation. This follow-up read is
        // only the returned projection; it does not participate in authorization.
        let snapshot = self.service.snapshot().map_err(|error| error.to_string())?;
        self.plugin_editor_state_from_snapshot(&snapshot, instance)
    }

    /// Internal immutable snapshot projection shared by regular reads and gesture begin.
    fn plugin_editor_state_from_snapshot(
        &self,
        snapshot: &float_engine::EngineSnapshot,
        instance: float_core::InstanceId,
    ) -> Result<PluginEditorState, String> {
        let effect = snapshot
            .project()
            .tracks()
            .iter()
            .find_map(|track| {
                track
                    .chain()
                    .iter()
                    .find(|effect| effect.id() == instance)
                    .map(|effect| (track, effect))
            })
            .ok_or_else(|| "plugin instance not found".to_owned())?;
        let (track, effect) = effect;
        let mut parameters = Vec::new();
        if effect.plugin_id().backend == float_core::PluginBackendKind::BuiltIn {
            if let Some(metadata) = float_core::builtin_effect_parameters(&effect.plugin_id().id) {
                parameters.extend(metadata.iter().map(|p| PluginEditorParameter {
                    id: p.id.to_owned(),
                    name: p.name.to_owned(),
                    unit: p.unit.to_owned(),
                    minimum: p.min,
                    maximum: p.max,
                    default_value: p.default,
                    value: effect.params().get(p.id).copied().unwrap_or(p.default),
                }));
            }
        } else if let Some(metadata) = snapshot.plugin_parameters().get(&instance) {
            let au = effect.plugin_id().backend == float_core::PluginBackendKind::Au;
            parameters.extend(metadata.iter().map(|p| {
                let id = if au {
                    p.id.to_string()
                } else {
                    format!("vst3:{}", p.id)
                };
                PluginEditorParameter {
                    value: effect.params().get(&id).copied().unwrap_or(p.default_value),
                    id,
                    name: p.name.clone(),
                    unit: if au {
                        p.unit.clone()
                    } else {
                        "normalized".to_owned()
                    },
                    minimum: if au { p.min_plain } else { 0.0 },
                    maximum: if au { p.max_plain } else { 1.0 },
                    default_value: p.default_value,
                }
            }));
        }
        let media_slots = effect
            .media_slots()
            .iter()
            .map(|slot| {
                let media_id = (*slot)?;
                let asset = snapshot
                    .project()
                    .pool()
                    .iter()
                    .find(|asset| asset.id() == media_id)?;
                Some(PluginEditorMediaSlot {
                    media_id,
                    name: media_display_name(asset),
                })
            })
            .collect();
        Ok(PluginEditorState {
            graph_generation: snapshot.graph_generation(),
            instance_id: instance,
            name: if effect.plugin_id().backend == float_core::PluginBackendKind::BuiltIn {
                effect.plugin_id().id.clone()
            } else {
                friendly_plugin_name(effect.plugin_id())
            },
            plugin_id: effect.plugin_id().clone(),
            enabled: effect.enabled(),
            revision: snapshot.revision().get(),
            sample_rate: snapshot.project().meta().sample_rate(),
            parameters,
            note_range: if effect.plugin_id().backend == float_core::PluginBackendKind::BuiltIn {
                float_dsp::physical::note_range(&effect.plugin_id().id)
            } else {
                None
            },
            media_slots,
            drum_track: (effect.plugin_id().backend == float_core::PluginBackendKind::BuiltIn
                && effect.plugin_id().id == "float.drums")
                .then(|| {
                    let project = snapshot.project();
                    DrumEditorTrack {
                        clips: track
                            .clips()
                            .iter()
                            .filter(|clip| matches!(clip.content, float_core::ClipContent::Midi(_)))
                            .cloned()
                            .collect(),
                        markers: project.markers().to_vec(),
                        tempo_changes: project.meta().tempo_map().segments().to_vec(),
                        meter_segments: project.meta().meter_map().segments().to_vec(),
                    }
                }),
        })
    }

    /// Commits one validated parameter gesture with a revision fence.
    pub fn set_plugin_editor_parameter(
        &self,
        instance: float_core::InstanceId,
        param_id: String,
        value: f64,
        base_revision: u64,
    ) -> Result<PluginEditorState, String> {
        self.set_plugin_editor_parameters(
            instance,
            [(param_id, value)].into_iter().collect(),
            base_revision,
        )
    }

    /// Sends the same revision-fenced bypass edit as the mixer for this instance.
    pub fn set_plugin_editor_enabled(
        &self,
        instance: float_core::InstanceId,
        enabled: bool,
        base_revision: u64,
    ) -> Result<PluginEditorState, String> {
        let before = self.plugin_editor_state(instance)?;
        if before.plugin_id.backend == float_core::PluginBackendKind::Clap {
            return Err("unsupported plugin backend".to_owned());
        }
        self.apply_batch_with_metadata(
            Batch::new(
                if enabled {
                    "Enable plugin"
                } else {
                    "Bypass plugin"
                },
                vec![Command::SetEffectEnabled(float_core::SetEffectEnabled {
                    instance,
                    enabled,
                })],
            ),
            ActionSource::Ui,
            None,
            Some(base_revision),
        )
        .map_err(|e| e.to_string())?;
        self.plugin_editor_state(instance)
    }

    /// Applies a preset as one validated, revision-fenced CommandBus transaction.
    pub fn set_plugin_editor_parameters(
        &self,
        instance: float_core::InstanceId,
        parameters: std::collections::BTreeMap<String, f64>,
        base_revision: u64,
    ) -> Result<PluginEditorState, String> {
        let before = self.plugin_editor_state(instance)?;
        if parameters.is_empty() || parameters.len() > before.parameters.len() {
            return Err("plugin parameter selection is empty or too large".to_owned());
        }
        let mut commands = Vec::with_capacity(parameters.len());
        for (param_id, value) in parameters {
            let parameter = before
                .parameters
                .iter()
                .find(|p| p.id == param_id)
                .ok_or_else(|| "plugin parameter not found".to_owned())?;
            if !value.is_finite() || value < parameter.minimum || value > parameter.maximum {
                return Err("plugin parameter value is outside its range".to_owned());
            }
            commands.push(Command::SetEffectParam(float_core::SetEffectParam {
                instance,
                param_id,
                value,
            }));
        }
        self.apply_batch_with_metadata(
            Batch::new("Adjust plugin parameters", commands),
            ActionSource::Ui,
            None,
            Some(base_revision),
        )
        .map_err(|e| e.to_string())?;
        self.plugin_editor_state(instance)
    }
}

/// Enumerates input sources without constructing or requiring a project runtime.
pub fn available_recording_inputs() -> Result<Vec<InputDeviceInfo>, DesktopError> {
    let mut devices = CpalBackend::new()
        .enumerate_input_devices()
        .unwrap_or_default();
    devices.extend(
        float_engine::enumerate_midi_inputs()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, name)| InputDeviceInfo {
                id,
                name,
                is_default: false,
            }),
    );
    devices.push(InputDeviceInfo {
        id: "midi-inject".to_owned(),
        name: "Injected MIDI (automation)".to_owned(),
        is_default: false,
    });
    devices.push(InputDeviceInfo {
        id: "file:<path>".to_owned(),
        name: "WAV file input (automation; replace <path>)".to_owned(),
        is_default: false,
    });
    Ok(devices)
}

fn pcm_f32_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for &sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod recording_input_selection_tests {
    use super::{audio_input_device_id, same_armed_midi_connection};
    use float_core::TrackId;
    use float_engine::RecordingStatus;
    use uuid::Uuid;

    #[test]
    fn legacy_empty_input_source_uses_default_without_rewriting_real_ids() {
        assert_eq!(audio_input_device_id(None), None);
        assert_eq!(audio_input_device_id(Some("")), None);
        assert_eq!(audio_input_device_id(Some(" \t ")), None);
        assert_eq!(audio_input_device_id(Some("midir:2")), None);
        assert_eq!(
            audio_input_device_id(Some("  device-id  ")),
            Some("  device-id  ".to_owned())
        );
    }

    #[test]
    fn same_hardware_midi_arm_reuses_the_open_connection() {
        let track = TrackId::from_uuid(Uuid::new_v4());
        let status = RecordingStatus {
            armed_track: Some(track),
            input_source: Some("midir:2".to_owned()),
            ..RecordingStatus::default()
        };

        assert!(same_armed_midi_connection(
            &status,
            true,
            Some(track),
            Some("midir:2")
        ));
        assert!(!same_armed_midi_connection(
            &status,
            true,
            Some(track),
            Some("midir:3")
        ));
        assert!(!same_armed_midi_connection(
            &status,
            false,
            Some(track),
            Some("midir:2")
        ));
    }
}

#[cfg(test)]
mod async_agent_import_revision_tests {
    use super::*;
    use crate::events::BroadcastEvent;
    use float_engine::EngineServiceError;
    use serde_json::{Value, json};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

    fn fixture(name: &str) -> (TempDir, DesktopFacade, Arc<EngineServiceThread>, TrackId) {
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join(format!("{name}.floatproj"));
        let (service, runtime, _) =
            float_tools::open_project_service(&project_dir, "test").unwrap();
        drop(runtime);
        let api = Arc::new(float_tools::ToolApi::new_with_draft_store(
            Arc::clone(&service),
            "desktop-test",
            PermissionLevel::ExecuteSafe,
            None,
            float_tools::DraftStore::default(),
        ));
        let facade = DesktopFacade::new(
            Arc::clone(&service),
            api,
            project_dir.clone(),
            "test",
            None,
            Some(0),
            Arc::new(Mutex::new(BackendStatusView::default())),
        );
        let track = TrackId::from_uuid(Uuid::new_v4());
        facade
            .apply_batch(Batch::new(
                "Add import target",
                vec![Command::AddTrack(float_core::AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "Import target".into(),
                })],
            ))
            .unwrap();
        (temp, facade, service, track)
    }

    fn write_wav(path: &Path, seconds: u32) {
        let mut writer = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for frame in 0..44_100_u64 * u64::from(seconds) {
            let value = ((frame as f32 * 0.03).sin() * 20_000.0) as i16;
            writer.write_sample(value).unwrap();
            writer.write_sample(value).unwrap();
        }
        writer.finalize().unwrap();
    }

    #[derive(Clone)]
    struct ImportEventRecorder(mpsc::Sender<BroadcastEvent>);

    impl EventSink for ImportEventRecorder {
        fn emit_json(&self, name: &str, payload: Value) {
            let _ = self.0.send(BroadcastEvent {
                event: name.to_owned(),
                payload,
            });
        }
    }

    fn record_progress() -> (ImportEventRecorder, mpsc::Receiver<BroadcastEvent>) {
        // The long decode test temporarily stops draining to commit a concurrent edit.
        // Keep all progress, as the original listener did, rather than disconnecting it.
        let (sender, receiver) = mpsc::channel();
        (ImportEventRecorder(sender), receiver)
    }

    fn wait_for_stage(
        receiver: &mpsc::Receiver<BroadcastEvent>,
        stage: &str,
        timeout: Duration,
    ) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            let event = receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("waiting for import stage {stage}: {error}"));
            assert_eq!(event.event, "float://import-progress");
            if event.payload["stage"] == stage {
                return event.payload;
            }
        }
    }

    fn agent_context() -> ApplyContext {
        user_context(PermissionLevel::ExecuteSafe, false).with_source(ActionSource::Ai)
    }

    #[test]
    fn loop_import_rejects_a_project_changed_after_the_stretch_was_measured() {
        let (temp, facade, service, track) = fixture("stale-stretch-import");
        let wav = temp.path().join("loop.wav");
        write_wav(&wav, 1);
        let (sink, events) = record_progress();
        let measured = service.snapshot().unwrap().revision().get();
        // The tempo (or anything else) changes after the drop computed its stretch.
        let concurrent = facade
            .apply_batch(Batch::new(
                "Concurrent project edit",
                vec![Command::AddTrack(float_core::AddTrack {
                    id: TrackId::from_uuid(Uuid::new_v4()),
                    kind: TrackKind::Audio,
                    name: "Concurrent edit".into(),
                })],
            ))
            .unwrap();
        facade
            .import_media_at(
                sink,
                &wav,
                Some(track),
                0,
                "stale-stretch-loop".into(),
                Some(0.75),
                Some(measured),
            )
            .unwrap();
        let terminal = wait_for_stage(&events, "failed", Duration::from_secs(30));
        assert!(
            terminal["error"]
                .as_str()
                .unwrap_or_default()
                .contains("revision")
        );
        let snapshot = service.snapshot().unwrap();
        assert_eq!(snapshot.revision().get(), concurrent.revision);
        assert!(snapshot.project().pool().is_empty());
        assert!(snapshot.project().track(track).unwrap().clips().is_empty());
    }

    #[test]
    fn loop_import_commits_stretch_and_creation_as_one_undoable_edit() {
        for on_existing_track in [false, true] {
            let (temp, facade, service, track) = fixture("stretch-import");
            let wav = temp.path().join("loop.wav");
            write_wav(&wav, 1);
            let (sink, events) = record_progress();
            let initial = service.snapshot().unwrap();
            let sample_rate = i64::from(initial.project().meta().sample_rate());
            facade
                .import_media_at(
                    sink,
                    &wav,
                    on_existing_track.then_some(track),
                    24_000,
                    "stretch-loop".into(),
                    Some(0.75),
                    None,
                )
                .unwrap();
            wait_for_stage(&events, "done", Duration::from_secs(30));
            let snapshot = service.snapshot().unwrap();
            assert_eq!(snapshot.revision().get(), initial.revision().get() + 1);
            assert_eq!(snapshot.project().pool().len(), 1);
            let landed = snapshot
                .project()
                .tracks()
                .iter()
                .find(|t| !t.clips().is_empty())
                .unwrap();
            assert_eq!(landed.id() == track, on_existing_track);
            let clip = landed.clips().first().unwrap();
            assert_eq!(
                clip.placement,
                ClipPlacement::Absolute {
                    start: SampleTime::new(24_000).unwrap()
                }
            );
            assert_eq!(
                clip.extent,
                ClipExtent::Samples {
                    len: sample_rate * 3 / 4
                }
            );
            let ClipContent::Audio(audio) = &clip.content else {
                panic!("expected audio clip")
            };
            assert_eq!(audio.source_len, sample_rate);
            assert_eq!(audio.stretch, StretchMode::Rate(0.75));
            assert_eq!(audio.pitch_semitones, 0.0);

            let end_sample = 24_000 + (sample_rate * 3 / 4) as u64;
            let rendered = facade
                .render_preview(SampleRange {
                    start_sample: 0,
                    end_sample: end_sample + 128,
                })
                .unwrap();
            assert_eq!(rendered.audio.len(), (end_sample as usize + 128) * 2);
            assert!(rendered.audio.iter().all(|sample| sample.is_finite()));
            assert!(
                rendered.audio[48_000..end_sample as usize * 2]
                    .iter()
                    .any(|sample| sample.abs() > 0.01)
            );
            assert!(
                rendered.audio[end_sample as usize * 2..]
                    .iter()
                    .all(|sample| sample.abs() < 1.0e-6)
            );

            facade.undo(true).unwrap();
            let undone = service.snapshot().unwrap();
            assert!(undone.project().pool().is_empty());
            assert!(
                undone
                    .project()
                    .tracks()
                    .iter()
                    .all(|t| t.clips().is_empty())
            );
            assert_eq!(
                undone.project().tracks().len(),
                initial.project().tracks().len()
            );
        }
    }

    #[test]
    fn external_revision_change_during_decode_rejects_agent_import_atomically() {
        let (temp, facade, service, track) = fixture("stale-agent-import");
        let wav = temp.path().join("long.wav");
        write_wav(&wav, 240);
        let (sink, events) = record_progress();
        let initial_snapshot = service.snapshot().unwrap();
        let start_revision = initial_snapshot.revision();
        let sample_rate = initial_snapshot.project().meta().sample_rate();
        let hash = blake3::hash(&std::fs::read(&wav).unwrap())
            .to_hex()
            .to_string();
        let project_dir = temp.path().join("stale-agent-import.floatproj");
        let proxy_path = project_dir
            .join("media/proxy")
            .join(format!("{hash}-{sample_rate}.wav"));
        std::fs::create_dir_all(proxy_path.parent().unwrap()).unwrap();
        let preexisting_proxy = b"pre-existing damaged proxy must survive rejected import";
        std::fs::write(&proxy_path, preexisting_proxy).unwrap();
        facade
            .import_media_to_track_with_context(
                sink,
                &wav,
                track,
                0,
                "agent-stale-import".into(),
                ImportCommitFence {
                    context: agent_context(),
                    expected_revision: Some(start_revision),
                },
            )
            .unwrap();

        let decode = wait_for_stage(&events, "decode", Duration::from_secs(30));
        assert!(decode["progress"].as_f64().unwrap_or_default() > 0.05);
        let external_commit = facade
            .apply_batch(Batch::new(
                "Concurrent project edit",
                vec![Command::AddTrack(float_core::AddTrack {
                    id: TrackId::from_uuid(Uuid::new_v4()),
                    kind: TrackKind::Audio,
                    name: "Concurrent edit".into(),
                })],
            ))
            .unwrap();

        let terminal = wait_for_stage(&events, "failed", Duration::from_secs(60));
        assert!(
            terminal["error"]
                .as_str()
                .unwrap_or_default()
                .contains("revision")
        );
        let snapshot = service.snapshot().unwrap();
        assert_eq!(snapshot.revision().get(), external_commit.revision);
        assert!(snapshot.project().pool().is_empty());
        assert!(snapshot.project().track(track).unwrap().clips().is_empty());
        assert!(
            !project_dir
                .join("media/original")
                .join(format!("{hash}.wav"))
                .exists(),
            "stale import must remove its uncommitted copied original"
        );
        assert_eq!(
            std::fs::read(proxy_path).unwrap(),
            preexisting_proxy,
            "stale import must restore the pre-existing proxy bytes"
        );
    }

    #[test]
    fn import_failure_event_does_not_expose_internal_error_text() {
        let (temp, facade, service, track) = fixture("private-import-path");
        let source = temp.path().join("private-parent").join("missing.wav");
        let (sink, events) = record_progress();
        facade
            .import_media_to_track_with_context(
                sink,
                &source,
                track,
                0,
                "missing-import".into(),
                ImportCommitFence {
                    context: agent_context(),
                    expected_revision: Some(service.snapshot().unwrap().revision()),
                },
            )
            .unwrap();
        let terminal = wait_for_stage(&events, "failed", Duration::from_secs(5));
        assert_eq!(terminal["error"], "Import failed.");
        assert!(terminal.get("tool_error").is_none());
        assert!(!terminal.to_string().contains("private-parent"));
    }

    #[test]
    fn import_progress_reads_legacy_payload_without_tool_error() {
        let legacy = json!({
            "job_id": "old", "file_name": "test.wav", "stage": "failed",
            "progress": 1.0, "error": "Legacy failure", "completion": null,
        });
        let progress: ImportProgress = serde_json::from_value(legacy.clone()).unwrap();
        assert!(progress.tool_error.is_none());
        assert_eq!(json!(progress), legacy);
    }

    #[test]
    fn import_refusal_event_keeps_the_engine_classification() {
        for (error, code, reason) in [
            (
                EngineServiceError::from(float_engine::ActivationDeferredReason::Busy),
                "busy",
                "graph_activation_busy",
            ),
            (
                EngineServiceError::GraphActivationRecoveryRequired,
                "internal",
                "plugin_recovery_required",
            ),
            (
                EngineServiceError::ClapRestoreUnavailable,
                "not_available",
                "clap_restore_unavailable",
            ),
        ] {
            let (temp, facade, service, _) = fixture("import-refusal");
            let wav = temp.path().join("short.wav");
            write_wav(&wav, 1);
            let (sink, events) = record_progress();
            let revision = service.snapshot().unwrap().revision();
            let expected = float_tools::graph_activation_refusal(&error).unwrap();
            // Inject the typed engine refusal at the job boundary without starting a plug-in.
            facade
                .spawn_import_job(
                    sink,
                    &wav,
                    "refused-import".into(),
                    ImportCommitFence {
                        context: agent_context(),
                        expected_revision: Some(revision),
                    },
                    move |_, _| Err(EngineServiceThreadError::Service(error).into()),
                )
                .unwrap();
            let terminal = wait_for_stage(&events, "failed", Duration::from_secs(5));
            assert!(terminal["error"].is_string());
            assert_eq!(terminal["tool_error"]["code"], code);
            assert_eq!(terminal["tool_error"]["details"]["reason"], reason);
            assert_eq!(terminal["tool_error"]["details"]["commit_applied"], false);
            assert_eq!(terminal["tool_error"], json!(expected));
            let snapshot = service.snapshot().unwrap();
            assert_eq!(snapshot.revision(), revision);
            assert!(snapshot.project().pool().is_empty());
        }
    }

    #[test]
    fn agent_import_commits_when_its_captured_revision_is_current() {
        let (temp, facade, service, track) = fixture("current-agent-import");
        let wav = temp.path().join("short.wav");
        write_wav(&wav, 1);
        let (sink, events) = record_progress();
        let expected_revision = service.snapshot().unwrap().revision();
        facade
            .import_media_to_track_with_context(
                sink,
                &wav,
                track,
                0,
                "agent-current-import".into(),
                ImportCommitFence {
                    context: agent_context(),
                    expected_revision: Some(expected_revision),
                },
            )
            .unwrap();

        let validate = events.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(validate.event, "float://import-progress");
        assert_eq!(
            validate.payload,
            json!({
                "job_id": "agent-current-import", "file_name": "short.wav",
                "stage": "validate", "progress": 0.0, "error": null, "completion": null,
            })
        );
        wait_for_stage(&events, "publish", Duration::from_secs(30));
        let completion = wait_for_stage(&events, "done", Duration::from_secs(30));
        assert_eq!(completion["job_id"], "agent-current-import");
        assert_eq!(completion["progress"], 1.0);
        facade.shutdown_imports();
        assert_eq!(
            events.try_iter().count(),
            0,
            "done is the sole terminal event"
        );
        assert_eq!(
            completion["completion"]["before_revision"],
            expected_revision.get()
        );
        let snapshot = service.snapshot().unwrap();
        assert_eq!(snapshot.revision().get(), expected_revision.get() + 1);
        assert_eq!(snapshot.project().pool().len(), 1);
        assert_eq!(snapshot.project().track(track).unwrap().clips().len(), 1);
    }
}

#[cfg(any(test, feature = "test-support"))]
/// Shared native-window lifecycle fixtures.
pub mod transport_lifecycle_tests {
    use super::*;

    /// Boots an isolated project with null audio.
    pub fn boot(directory: &tempfile::TempDir) -> crate::boot::BootedRuntime {
        let config_dir = directory.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        crate::boot::boot_runtime(
            &crate::boot::BootOptions {
                project_dir: directory.path().join("project"),
                force_new: true,
                app_version: "transport-lifecycle-test".into(),
                config_dir,
                work_root: directory.path().join("work"),
                audio: crate::runtime::AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter {
                on_unclean: crate::boot::UncleanShutdownPolicy::Discard,
                on_backup: crate::boot::BackupPolicy::Abort,
            },
        )
        .unwrap()
    }

    /// Returns the number of outstanding transport clients.
    pub fn live(facade: &DesktopFacade) -> usize {
        facade.transport_toggles.lock().unwrap().live()
    }
}

#[cfg(test)]
mod transport_lifecycle_regression {
    use super::transport_lifecycle_tests::{boot, live};
    use super::*;
    #[test]
    fn a_hundred_native_window_lifecycles_retire_every_ticket_without_a_webview_release() {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot(&directory);
        let facade = &booted.facade;
        for generation in 1..=100_u64 {
            let ticket = facade
                .transport_register_in_window("plugin-editor-a", generation)
                .unwrap();
            facade
                .transport_toggle_in_window("plugin-editor-a", generation, &format!("{ticket}:1"))
                .unwrap();
            // React cleanup never ran: only the native Destroyed callback retires the ticket.
            assert_eq!(
                facade.transport_retire_window("plugin-editor-a", generation),
                1
            );
            assert_eq!(live(facade), 0, "cycle {generation}");
            assert!(matches!(
                facade.transport_toggle_in_window(
                    "plugin-editor-a",
                    generation,
                    &format!("{ticket}:2")
                ),
                Err(DesktopError::UnknownTransportClient)
            ));
        }
        booted.runtime.close_session().unwrap();
    }

    #[test]
    fn a_late_destroyed_of_an_old_window_keeps_the_newer_same_label_window_and_other_windows() {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot(&directory);
        let facade = &booted.facade;
        let label = "plugin-editor-same";
        let old = facade.transport_register_in_window(label, 1).unwrap();
        let other = facade
            .transport_register_in_window("plugin-editor-other", 7)
            .unwrap();
        let main = facade.transport_register("main").unwrap();
        // The label is reused by a newer concrete window before the old Destroyed callback runs.
        let newer = facade.transport_register_in_window(label, 2).unwrap();
        assert_eq!(
            facade.transport_retire_window(label, 1),
            1,
            "only the old generation"
        );
        assert_eq!(live(facade), 3);
        // The stale generation cannot drive the newer window's ticket, nor the retired ticket anything.
        let before = facade
            .transport_toggle("main", &format!("{main}:1"))
            .unwrap()
            .playing;
        assert!(matches!(
            facade.transport_toggle_in_window(label, 1, &format!("{newer}:1")),
            Err(DesktopError::WrongTransportSource)
        ));
        assert!(matches!(
            facade.transport_toggle_in_window(label, 1, &format!("{old}:1")),
            Err(DesktopError::UnknownTransportClient)
        ));
        let after = facade
            .transport_toggle_in_window(label, 2, &format!("{newer}:1"))
            .unwrap()
            .playing;
        assert_ne!(
            before, after,
            "the newer window's ticket still works and toggled once"
        );
        assert!(
            facade
                .transport_toggle_in_window("plugin-editor-other", 7, &format!("{other}:1"))
                .is_ok()
        );
        // Retiring the old generation a second time is a no-op for everyone else.
        assert_eq!(facade.transport_retire_window(label, 1), 0);
        assert_eq!(live(facade), 3);
        booted.runtime.close_session().unwrap();
    }

    #[test]
    fn handoff_seal_retires_tickets_and_queued_presses_so_the_old_project_cannot_play_again() {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot(&directory);
        let facade = &booted.facade;
        let ticket = facade.transport_register("main").unwrap();
        let first = facade
            .transport_toggle("main", &format!("{ticket}:1"))
            .unwrap()
            .playing;
        assert!(first);
        // Queued presses (2 and 3) were held back while the ACK of press 1 was pending.
        facade.transport_seal_for_handoff();
        assert_eq!(live(facade), 0);
        for sequence in 2..=3 {
            assert!(matches!(
                facade.transport_toggle("main", &format!("{ticket}:{sequence}")),
                Err(DesktopError::TransportSealed)
            ));
        }
        assert!(matches!(
            facade.transport_register("main"),
            Err(DesktopError::TransportSealed)
        ));
        // An aborted handoff admits a NEW registration, but the retired ticket stays retired.
        facade.transport_reopen_after_handoff();
        assert!(matches!(
            facade.transport_toggle("main", &format!("{ticket}:2")),
            Err(DesktopError::UnknownTransportClient)
        ));
        let fresh = facade.transport_register("main").unwrap();
        assert_ne!(fresh, ticket);
        let stopped = facade
            .transport_toggle("main", &format!("{fresh}:1"))
            .unwrap();
        assert!(
            !stopped.playing,
            "exactly one toggle (play->stop) reached the engine"
        );
        booted.runtime.close_session().unwrap();
    }
}

#[cfg(test)]
mod recording_stream_error_tests {
    use super::*;
    use float_engine::{AudioError, AudioErrorKind, BackendEvent, CaptureBlockMetadata};
    use tempfile::TempDir;

    struct StubInputStream {
        events: Vec<BackendEvent>,
        fail_stop: bool,
    }

    impl AudioInputStream for StubInputStream {
        fn start(&self) -> Result<(), AudioError> {
            Ok(())
        }

        fn stop(&self) -> Result<(), AudioError> {
            if self.fail_stop {
                Err(AudioError {
                    kind: AudioErrorKind::Backend,
                    message: "simulated stop failure".to_owned(),
                })
            } else {
                Ok(())
            }
        }

        fn poll_events(&mut self) -> Vec<BackendEvent> {
            std::mem::take(&mut self.events)
        }
    }

    fn setup_active_audio_recording(
        name: &str,
        stream: StubInputStream,
        trigger_metadata_fault: bool,
    ) -> (TempDir, DesktopFacade, TrackId, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join(format!("{name}.floatproj"));
        let (service, runtime, _) =
            float_tools::open_project_service(&project_dir, "test").unwrap();
        drop(runtime);
        let api = Arc::new(float_tools::ToolApi::new_with_draft_store(
            Arc::clone(&service),
            "desktop-test",
            PermissionLevel::ExecuteSafe,
            None,
            float_tools::DraftStore::default(),
        ));
        let facade = DesktopFacade::new(
            Arc::clone(&service),
            api,
            project_dir.clone(),
            "test",
            None,
            Some(0),
            Arc::new(Mutex::new(BackendStatusView::default())),
        );
        let track = TrackId::from_uuid(Uuid::new_v4());
        facade
            .apply_batch(Batch::new(
                "Add audio track",
                vec![Command::AddTrack(float_core::AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "Audio".into(),
                })],
            ))
            .unwrap();
        let path = project_dir.join("media").join("take.tmp.wav");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut metadata = CaptureBlockMetadata::legacy(0, 2, 1);
        metadata.session_id = format!("session-{name}");
        let (mut sink, writer) = AudioRecordingWriter::create_owned(
            &path,
            48_000,
            1,
            1024,
            metadata.session_id.clone(),
            &metadata,
        )
        .unwrap();
        let monitor = sink.monitor();
        if trigger_metadata_fault {
            sink.push(&[0.25, -0.25]);
        } else {
            sink.push_with_metadata(&[0.25, -0.25], &metadata).unwrap();
        }
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            writer.finish_owned()
        });
        {
            let mut controller = facade.recording.lock().unwrap();
            controller.status.recording = true;
            controller.status.armed_track = Some(track);
            controller.active = Some(ActiveRecording::Audio {
                stream: Box::new(stream),
                stop,
                writer: worker,
                temporary_path: path.clone(),
                monitor,
                waveform: Arc::new(Mutex::new(Waveform::new())),
                start_sample: 0,
                track,
            });
        }
        (temp, facade, track, path)
    }

    #[test]
    fn stop_recording_reports_input_stream_xrun_without_metadata_fault() {
        let (_temp, facade, track, path) = setup_active_audio_recording(
            "xrun",
            StubInputStream {
                events: vec![BackendEvent::StreamError {
                    kind: AudioErrorKind::Xrun,
                    message: "audio input buffer overrun (xrun)".to_owned(),
                }],
                fail_stop: false,
            },
            false,
        );
        let error = facade.stop_recording().unwrap_err();
        assert!(matches!(
            error,
            DesktopError::Recording(RecordingError::OwnedCaptureStreamError {
                kind: AudioErrorKind::Xrun,
                ..
            })
        ));
        let rendered = error.to_string();
        assert!(rendered.contains("overrun") && rendered.contains("Xrun"));
        assert!(!rendered.to_lowercase().contains("metadata fault"));

        let status = facade.recording.lock().unwrap().status.clone();
        assert!(!status.recording);
        assert_eq!(status.recording_error.as_deref(), Some(rendered.as_str()));
        assert_eq!(
            status.partial_file.as_deref(),
            Some(path.display().to_string().as_str())
        );
        assert!(path.exists());
        assert!(path.with_extension("capture.json").exists());
        let snapshot = facade.service.snapshot().unwrap();
        let target = snapshot
            .project()
            .tracks()
            .iter()
            .find(|t| t.id() == track)
            .unwrap();
        assert!(target.clips().is_empty(), "errored take must not commit");
    }

    #[test]
    fn stop_recording_unknown_backend_stream_error_does_not_claim_overrun_or_metadata_fault() {
        let (_temp, facade, _track, path) = setup_active_audio_recording(
            "backend",
            StubInputStream {
                events: vec![BackendEvent::StreamError {
                    kind: AudioErrorKind::Backend,
                    message: "audio input stream failed (unspecified backend error)".to_owned(),
                }],
                fail_stop: false,
            },
            false,
        );
        let error = facade.stop_recording().unwrap_err();
        assert!(matches!(
            error,
            DesktopError::Recording(RecordingError::OwnedCaptureStreamError {
                kind: AudioErrorKind::Backend,
                ..
            })
        ));
        let lower = error.to_string().to_lowercase();
        assert!(!lower.contains("overrun") && !lower.contains("xrun"));
        assert!(!lower.contains("metadata fault"));
        assert!(path.exists());
    }

    #[test]
    fn stop_recording_preserves_true_metadata_fault_distinct_from_stream_error() {
        let (_temp, facade, _track, path) = setup_active_audio_recording(
            "metadata-fault",
            StubInputStream {
                events: Vec::new(),
                fail_stop: false,
            },
            true,
        );
        let error = facade.stop_recording().unwrap_err();
        assert!(matches!(
            error,
            DesktopError::Recording(RecordingError::OwnedCaptureFault { .. })
        ));
        assert!(error.to_string().contains("metadata fault"));
        assert!(path.exists());
    }

    #[test]
    fn stop_recording_stream_stop_failure_still_preserves_active_recording() {
        let (_temp, facade, _track, _path) = setup_active_audio_recording(
            "stop-fail",
            StubInputStream {
                events: Vec::new(),
                fail_stop: true,
            },
            false,
        );
        assert!(facade.stop_recording().is_err());
        let controller = facade.recording.lock().unwrap();
        assert!(controller.active.is_some());
        if let Some(ActiveRecording::Audio { stop, .. }) = &controller.active {
            stop.store(true, Ordering::Release);
        }
    }
}
