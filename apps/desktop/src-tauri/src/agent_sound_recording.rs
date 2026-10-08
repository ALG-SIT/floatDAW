//! Shared Agent operations for sample loading and recording.

use crate::facade::{DesktopError, DesktopFacade, InstrumentZoneLoad};
use crate::{factory_instruments, factory_kit};
use float_core::{ApplyContext, InstanceId, ProjectRevision, TrackId};
use float_engine::InjectedMidiEvent;
use float_tools::{AgentToolDescription, ToolError, ToolErrorCode, ToolResult};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LoadSampleArgs {
    instance_id: InstanceId,
    slot: u32,
    path: PathBuf,
    expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ClearSampleArgs {
    instance_id: InstanceId,
    slot: u32,
    expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FactoryKitArgs {
    instance_id: InstanceId,
    expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FactoryInstrumentArgs {
    instance_id: InstanceId,
    instrument_id: String,
    expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StopRecordingArgs {
    recording_session_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ArmRecordingArgs {
    track_id: Option<TrackId>,
    input_source: Option<String>,
    count_in_bars: u8,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InjectMidiArgs {
    events: Vec<MidiEventArgs>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MidiEventArgs {
    at_ms: Option<f64>,
    sample_offset: Option<u64>,
    status: u8,
    data1: u8,
    data2: u8,
}

fn description<T: JsonSchema>(name: &str, description: &str) -> AgentToolDescription {
    AgentToolDescription {
        method: name.to_owned(),
        description: description.to_owned(),
        parameters: serde_json::to_value(schemars::schema_for!(T))
            .unwrap_or_else(|_| json!({"type":"object", "additionalProperties":false})),
    }
}

pub(crate) fn descriptions() -> Vec<AgentToolDescription> {
    vec![
        description::<LoadSampleArgs>(
            "load_instrument_sample",
            "Load a local audio file into one instrument sample slot as one revision-guarded edit.",
        ),
        description::<ClearSampleArgs>(
            "clear_instrument_sample",
            "Clear one instrument sample slot as one revision-guarded edit.",
        ),
        description::<FactoryKitArgs>(
            "load_factory_drum_kit",
            "Load the bundled factory drum samples in one revision-guarded edit.",
        ),
        description::<FactoryInstrumentArgs>(
            "load_factory_instrument",
            "Load a bundled multisampled instrument in one revision-guarded edit.",
        ),
        description::<ArmRecordingArgs>("arm_recording", "Arm an audio or MIDI track for capture."),
        description::<EmptyArgs>("start_recording", "Start recording on the armed track."),
        description::<StopRecordingArgs>(
            "stop_recording",
            "Stop the take owned by recording_session_id and commit it as one undoable edit.",
        ),
        description::<InjectMidiArgs>(
            "inject_midi",
            "Inject timestamped MIDI events into an active midi-inject recording.",
        ),
        description::<EmptyArgs>(
            "get_factory_instrument_catalog",
            "List the bundled factory instruments available to load.",
        ),
    ]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

pub(crate) fn requires_execution(method: &str) -> Option<bool> {
    Some(match method {
        "get_factory_instrument_catalog" => false,
        "load_instrument_sample"
        | "clear_instrument_sample"
        | "load_factory_drum_kit"
        | "load_factory_instrument"
        | "arm_recording"
        | "start_recording"
        | "stop_recording"
        | "inject_midi" => true,
        _ => return None,
    })
}

/// Executes one sound or recording operation using the authenticated caller context.
pub(crate) fn call(
    facade: &DesktopFacade,
    method: &str,
    params: Value,
    context: ApplyContext,
) -> Option<ToolResult<Value>> {
    Some(call_inner(facade, method, params, context))
}

fn call_inner(
    facade: &DesktopFacade,
    method: &str,
    params: Value,
    context: ApplyContext,
) -> ToolResult<Value> {
    match method {
        "load_instrument_sample" => {
            let args: LoadSampleArgs = decode(params)?;
            let result = facade
                .load_instrument_zones_with_context(
                    InstrumentZoneLoad {
                        instance: args.instance_id,
                        assignments: &[(args.slot, args.path)],
                        parameters: &[],
                        clear_slots: &[],
                        label: "Load instrument sample",
                        expected_revision: ProjectRevision::new(args.expected_revision),
                    },
                    context.clone(),
                )
                .map_err(map_error)?;
            serde_json::to_value(result).map_err(desktop_error)
        }
        "clear_instrument_sample" => {
            let args: ClearSampleArgs = decode(params)?;
            let result = facade
                .clear_instrument_media_at_revision_with_context(
                    args.instance_id,
                    args.slot,
                    "Clear instrument sample",
                    ProjectRevision::new(args.expected_revision),
                    context.clone(),
                )
                .map_err(map_error)?;
            serde_json::to_value(result).map_err(desktop_error)
        }
        "load_factory_drum_kit" => {
            let args: FactoryKitArgs = decode(params)?;
            let staged = factory_kit::stage_drum_kit().map_err(desktop_error)?;
            let result = facade
                .load_instrument_zones_with_context(
                    InstrumentZoneLoad {
                        instance: args.instance_id,
                        assignments: staged.assignments(),
                        parameters: &[],
                        clear_slots: &[],
                        label: "Load factory drum kit",
                        expected_revision: ProjectRevision::new(args.expected_revision),
                    },
                    context.clone(),
                )
                .map_err(map_error)?;
            serde_json::to_value(result).map_err(desktop_error)
        }
        "load_factory_instrument" => {
            let args: FactoryInstrumentArgs = decode(params)?;
            let staged = factory_instruments::stage_factory_instrument(&args.instrument_id)
                .map_err(desktop_error)?;
            let result = facade
                .load_instrument_zones_with_context(
                    InstrumentZoneLoad {
                        instance: args.instance_id,
                        assignments: staged.assignments(),
                        parameters: staged.parameters(),
                        clear_slots: staged.clear_slots(),
                        label: staged.label(),
                        expected_revision: ProjectRevision::new(args.expected_revision),
                    },
                    context.clone(),
                )
                .map_err(map_error)?;
            serde_json::to_value(result).map_err(desktop_error)
        }
        "arm_recording" => {
            let args: ArmRecordingArgs = decode(params)?;
            serde_json::to_value(
                facade
                    .arm_recording(args.track_id, args.input_source, args.count_in_bars)
                    .map_err(map_error)?,
            )
            .map_err(desktop_error)
        }
        "start_recording" => {
            let _: EmptyArgs = decode(params)?;
            serde_json::to_value(facade.start_recording().map_err(map_error)?)
                .map_err(desktop_error)
        }
        "stop_recording" => {
            let args: StopRecordingArgs = decode(params)?;
            serde_json::to_value(
                facade
                    .stop_recording_session_with_context(&args.recording_session_id, context)
                    .map_err(map_error)?,
            )
            .map_err(desktop_error)
        }
        "inject_midi" => {
            let args: InjectMidiArgs = decode(params)?;
            let events = args
                .events
                .into_iter()
                .map(|event| InjectedMidiEvent {
                    at_ms: event.at_ms,
                    sample_offset: event.sample_offset,
                    status: event.status,
                    data1: event.data1,
                    data2: event.data2,
                })
                .collect();
            serde_json::to_value(facade.inject_midi(events).map_err(map_error)?)
                .map_err(desktop_error)
        }
        "get_factory_instrument_catalog" => {
            let _: EmptyArgs = decode(params)?;
            Ok(json!(
                factory_instruments::FACTORY_INSTRUMENTS
                    .iter()
                    .map(|item| json!({"id": item.id, "name": item.name}))
                    .collect::<Vec<_>>()
            ))
        }
        _ => Err(ToolError::new(
            ToolErrorCode::NotFound,
            "Unknown sound or recording operation.",
        )),
    }
}

fn decode<T: for<'de> Deserialize<'de>>(value: Value) -> ToolResult<T> {
    serde_json::from_value(value).map_err(|_| {
        ToolError::new(
            ToolErrorCode::Validation,
            "Operation parameters are invalid.",
        )
    })
}

fn map_error(error: DesktopError) -> ToolError {
    if let DesktopError::Service(float_engine::EngineServiceThreadError::Service(
        float_engine::EngineServiceError::Command(float_core::CommandError::StaleDraft {
            base,
            current,
        }),
    )) = error
    {
        return ToolError::new(
            ToolErrorCode::StaleDraft,
            "The project changed after the supplied revision was captured.",
        )
        .with_detail("expected_revision", json!(base))
        .with_detail("current_revision", json!(current))
        .with_hint("Read the current project revision and retry the operation.");
    }
    ToolError::new(
        ToolErrorCode::Validation,
        "The sound or recording operation could not be completed.",
    )
}

fn desktop_error(_: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        ToolErrorCode::Internal,
        "The operation result could not be serialized.",
    )
}

#[cfg(test)]
mod tests {
    use super::{
        ClearSampleArgs, FactoryInstrumentArgs, StopRecordingArgs, call_inner, decode,
        descriptions, requires_execution,
    };
    use crate::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
    use crate::runtime::AudioMode;
    use float_core::{
        ActionSource, Actor, AddClip, AddTrack, ApplyContext, Batch, BeatTick, ClipContent,
        ClipExtent, ClipId, ClipPlacement, Command, CommandPolicy, InsertEffect, MidiClipContent,
        Note, PermissionLevel, TrackId, TrackKind,
    };
    use float_engine::InjectedMidiEvent;
    use float_tools::{SampleRange, ToolErrorCode};
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};
    use uuid::Uuid;

    fn boot(directory: &std::path::Path) -> crate::boot::BootedRuntime {
        boot_runtime(
            &BootOptions {
                project_dir: directory.join("test.floatproj"),
                force_new: true,
                app_version: "agent-sound-test".into(),
                config_dir: directory.join("config"),
                work_root: directory.join("work"),
                audio: AudioMode::Null,
            },
            &NonInteractivePrompter::default(),
        )
        .expect("headless boot")
    }

    fn ai_context() -> ApplyContext {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        ApplyContext::execute(
            Actor::AI {
                session_id: "agent-sound-test".into(),
            },
            float_core::Timestamp::new(timestamp),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
        )
        .with_source(ActionSource::Ai)
    }

    #[test]
    fn sound_operations_publish_revision_fenced_schemas_and_reject_unknown_fields() {
        let catalog = descriptions();
        for method in [
            "load_instrument_sample",
            "clear_instrument_sample",
            "load_factory_drum_kit",
            "load_factory_instrument",
        ] {
            let description = catalog.iter().find(|entry| entry.method == method).unwrap();
            let required = description.parameters["required"]
                .as_array()
                .expect("required fields are in the schema");
            assert!(required.iter().any(|field| field == "expected_revision"));
            assert_eq!(requires_execution(method), Some(true));
        }
        assert_eq!(
            requires_execution("get_factory_instrument_catalog"),
            Some(false)
        );
        let stop_description = catalog
            .iter()
            .find(|entry| entry.method == "stop_recording")
            .unwrap();
        assert!(
            stop_description.parameters["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|field| field == "recording_session_id")
        );
        assert_eq!(requires_execution("unregistered"), None);
        assert!(
            decode::<ClearSampleArgs>(json!({
                "instance_id": "00000000-0000-0000-0000-000000000001",
                "slot": 0,
                "expected_revision": 0,
                "unexpected": true
            }))
            .is_err()
        );
        assert!(
            decode::<FactoryInstrumentArgs>(json!({
                "instance_id": "00000000-0000-0000-0000-000000000001",
                "instrument_id": "piano"
            }))
            .is_err()
        );
        assert!(decode::<StopRecordingArgs>(json!({})).is_err());
    }

    #[test]
    fn headless_midi_inject_recording_commits_one_ai_clip() {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot(directory.path());
        let track = TrackId::from_uuid(Uuid::new_v4());
        booted
            .facade
            .apply_batch(Batch::new(
                "Create MIDI track",
                vec![Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Midi,
                    name: "Recorded MIDI".into(),
                })],
            ))
            .unwrap();
        booted
            .facade
            .arm_recording(Some(track), Some("midi-inject".into()), 0)
            .unwrap();
        let first_status = booted.facade.start_recording().unwrap();
        let first_session_id = first_status
            .recording_session_id
            .clone()
            .expect("start returns the owner ID");
        booted
            .facade
            .inject_midi(vec![
                InjectedMidiEvent::note_on(0, 60, 100, 0.0),
                InjectedMidiEvent::note_off(0, 60, 50.0),
            ])
            .unwrap();
        let before_stop = booted.facade.revision().unwrap();
        booted
            .facade
            .stop_recording_session_with_context(&first_session_id, ai_context())
            .unwrap();
        let state = booted.facade.query_state().unwrap();
        assert_eq!(state.revision, before_stop + 1);
        assert_eq!(state.tracks[0].clips.len(), 1);
        assert!(matches!(state.history[0].actor, Actor::AI { .. }));
        assert_eq!(state.history[0].source, ActionSource::Ai);
        booted
            .facade
            .arm_recording(Some(track), Some("midi-inject".into()), 0)
            .unwrap();
        let second_status = booted.facade.start_recording().unwrap();
        let second_session_id = second_status
            .recording_session_id
            .clone()
            .expect("new take gets a new owner ID");
        assert_ne!(first_session_id, second_session_id);
        booted
            .facade
            .inject_midi(vec![
                InjectedMidiEvent::note_on(0, 62, 100, 0.0),
                InjectedMidiEvent::note_off(0, 62, 50.0),
            ])
            .unwrap();
        assert!(
            booted
                .facade
                .stop_recording_session_with_context(&first_session_id, ai_context())
                .is_err()
        );
        let still_recording = booted.facade.query_state().unwrap();
        assert!(still_recording.recording.recording);
        assert_eq!(
            still_recording.recording.recording_session_id.as_deref(),
            Some(second_session_id.as_str())
        );
        booted
            .facade
            .stop_recording_session_with_context(&second_session_id, ai_context())
            .unwrap();
        let finished = booted.facade.query_state().unwrap();
        assert_eq!(finished.tracks[0].clips.len(), 2);
        assert!(finished.recording.recording_session_id.is_none());
        booted.runtime.close_session().unwrap();
    }

    #[test]
    fn factory_kit_renders_non_silent_audio_and_undo_restores_previous_sound() {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot(directory.path());
        let track = TrackId::from_uuid(Uuid::new_v4());
        let instance = float_core::InstanceId::from_uuid(Uuid::new_v4());
        let len = BeatTick::new(float_core::TICKS_PER_QUARTER * 2).unwrap();
        let note_len = BeatTick::new(float_core::TICKS_PER_QUARTER / 2).unwrap();
        booted
            .facade
            .apply_batch(Batch::new(
                "Create drum instrument and note",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Midi,
                        name: "Drums".into(),
                    }),
                    Command::InsertEffect(InsertEffect {
                        track,
                        instance,
                        plugin_id: "builtin:float.drums".into(),
                        at: 0,
                    }),
                    Command::AddClip(AddClip {
                        track,
                        clip: ClipId::from_uuid(Uuid::new_v4()),
                        placement: ClipPlacement::Musical {
                            start: BeatTick::ZERO,
                        },
                        extent: ClipExtent::Musical { len },
                        content: ClipContent::Midi(MidiClipContent {
                            notes: vec![Note::new(BeatTick::ZERO, note_len, 36, 110)],
                            events: Vec::new(),
                            local_start: BeatTick::ZERO,
                            local_len: len,
                        }),
                    }),
                ],
            ))
            .unwrap();
        let range = SampleRange {
            start_sample: 0,
            end_sample: 24_000,
        };
        let before = booted.facade.render_preview(range).unwrap().audio;
        let expected_revision = booted.facade.revision().unwrap();
        let stale = call_inner(
            &booted.facade,
            "load_factory_drum_kit",
            json!({
                "instance_id": instance,
                "expected_revision": expected_revision.saturating_sub(1)
            }),
            ai_context(),
        )
        .unwrap_err();
        assert_eq!(stale.code(), ToolErrorCode::StaleDraft);
        assert_eq!(booted.facade.revision().unwrap(), expected_revision);
        assert_eq!(booted.facade.render_preview(range).unwrap().audio, before);
        let loaded = call_inner(
            &booted.facade,
            "load_factory_drum_kit",
            json!({"instance_id": instance, "expected_revision": expected_revision}),
            ai_context(),
        )
        .unwrap();
        assert_eq!(loaded["revision"].as_u64(), Some(expected_revision + 1));
        let after = booted.facade.render_preview(range).unwrap().audio;
        assert!(after.iter().all(|sample| sample.is_finite()));
        assert!(after.iter().any(|sample| sample.abs() > 1e-6));
        assert_ne!(
            before, after,
            "loading the factory sample must change rendered audio"
        );
        booted
            .facade
            .undo_at_revision(expected_revision + 1, true)
            .unwrap();
        let undone = booted.facade.render_preview(range).unwrap().audio;
        assert_eq!(
            before, undone,
            "undo restores the previous instrument sound"
        );
        booted.runtime.close_session().unwrap();
    }
}
