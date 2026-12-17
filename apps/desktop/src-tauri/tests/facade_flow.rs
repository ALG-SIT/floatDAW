//! Headless desktop façade, destructive confirmation, and resident bridge tests.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};

use float_core::{
    AddTrack, Batch, ClipId, Command, Db, DeleteTrack, DurationValue, PermissionLevel, SetClipGain,
    SetClipReversed, SetTrackParam, SplitClip, TrackId, TrackKind, TrackParam,
};
use float_desktop::{BackendStatusView, DesktopFacade, ResidentHttpServer};
#[cfg(unix)]
use float_tools::{BridgeClient, BridgeServer};
use float_tools::{DraftStore, HttpAuthRegistry, ToolApi, ToolApiBackend, open_project_service};
use tempfile::tempdir;
use uuid::Uuid;

// These integration fixtures each own a Service thread and some tests additionally open HTTP or
// Unix sockets. Keeping their lifetimes disjoint prevents the test process from exhausting a
// constrained file-descriptor budget while still allowing unrelated integration binaries to run
// in parallel.
static FACADE_FIXTURE_LOCK: Mutex<()> = Mutex::new(());

fn setup() -> (
    MutexGuard<'static, ()>,
    tempfile::TempDir,
    Arc<float_engine::EngineServiceThread>,
    DesktopFacade,
    DraftStore,
) {
    let fixture_guard = FACADE_FIXTURE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let project_dir = temp.path().join("facade.floatproj");
    let (service, rt, _) = open_project_service(&project_dir, "test").unwrap();
    drop(rt);
    let drafts = DraftStore::default();
    let api = Arc::new(ToolApi::new_with_draft_store(
        Arc::clone(&service),
        "desktop-test",
        PermissionLevel::ExecuteSafe,
        None,
        drafts.clone(),
    ));
    let facade = DesktopFacade::new(
        Arc::clone(&service),
        api,
        project_dir,
        "test",
        None,
        Some(0),
        Arc::new(Mutex::new(BackendStatusView::default())),
    );
    (fixture_guard, temp, service, facade, drafts)
}

fn add_track_batch(track: TrackId, label: &str) -> Batch {
    Batch::new(
        label,
        vec![Command::AddTrack(AddTrack {
            id: track,
            kind: TrackKind::Audio,
            name: label.to_owned(),
        })],
    )
}

#[test]
fn facade_apply_batch_revalidates_untrusted_webview_commands() {
    let (_fixture, _temp, _service, facade, _drafts) = setup();
    let missing = TrackId::from_uuid(Uuid::new_v4());
    let invalid = Batch::new(
        "Invalid WebView batch",
        vec![Command::SetTrackParam(SetTrackParam {
            track: missing,
            value: TrackParam::Mute(true),
        })],
    );

    assert!(facade.apply_batch(invalid).is_err());
    assert_eq!(facade.query_state().unwrap().revision, 0);

    facade
        .apply_batch(add_track_batch(missing, "Validated track"))
        .unwrap();
    assert_eq!(facade.query_state().unwrap().revision, 1);
}

#[test]
fn plugin_bus_layout_query_is_read_only_and_uses_live_descriptors() {
    let (_fixture, _temp, _service, facade, _drafts) = setup();
    assert!(facade.query_plugin_bus_layouts().unwrap().is_empty());

    // The query is intentionally independent of the committed revision and cannot
    // create a project change when no live native descriptor is present.
    let before = facade.revision().unwrap();
    let _ = facade.query_plugin_bus_layouts().unwrap();
    assert_eq!(facade.revision().unwrap(), before);
}

#[test]
fn facade_tracks_explicit_save_state_and_creates_empty_midi_clips() {
    let (_fixture, _temp, _service, facade, _drafts) = setup();
    assert!(!facade.query_state().unwrap().has_unsaved_changes);

    let track = TrackId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Add MIDI track",
            vec![Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "MIDI 1".to_owned(),
            })],
        ))
        .unwrap();
    assert!(facade.query_state().unwrap().has_unsaved_changes);

    let clip = ClipId::from_uuid(Uuid::new_v4());
    facade.create_midi_clip(track, clip, 0, 4).unwrap();
    let state = facade.query_state().unwrap();
    let created = &state.tracks[0].clips[0];
    assert_eq!(created.clip_id, clip);
    assert!(matches!(
        &created.content,
        float_core::ClipContent::Midi(content)
            if content.notes.is_empty()
                && content.events.is_empty()
                && content.local_len.get() == 4 * 4 * float_core::TICKS_PER_QUARTER
    ));

    let saved = facade.save_project().unwrap();
    let state = facade.query_state().unwrap();
    assert_eq!(saved, state.revision);
    assert!(!state.has_unsaved_changes);
}

#[test]
fn track_deletion_uses_apply_batch_and_not_the_irreversible_rpc() {
    let (_fixture, _temp, _service, facade, _drafts) = setup();
    let track = TrackId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(add_track_batch(track, "Delete target"))
        .unwrap();
    let delete = Batch::new(
        "Delete target",
        vec![Command::DeleteTrack(DeleteTrack { track })],
    );

    assert!(
        facade
            .apply_confirmed_destructive(delete.clone(), false, facade.revision().unwrap())
            .is_err()
    );
    assert_eq!(facade.query_state().unwrap().tracks.len(), 1);

    assert!(matches!(
        facade.apply_confirmed_destructive(delete.clone(), true, facade.revision().unwrap()),
        Err(float_desktop::DesktopError::NotDestructive)
    ));
    facade.apply_batch(delete).unwrap();
    assert!(facade.query_state().unwrap().tracks.is_empty());
}

#[test]
#[cfg(unix)]
fn bridge_proposal_ui_adoption_and_mcp_history_share_one_command_bus() {
    let (_fixture, temp, service, facade, drafts) = setup();
    let project_dir = temp.path().join("facade.floatproj");
    let _bridge = match BridgeServer::start(&project_dir, Arc::clone(&service), drafts, None) {
        Ok(bridge) => bridge,
        Err(float_tools::BridgeError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            eprintln!("skipping Unix bridge test: local sockets are not permitted");
            return;
        }
        Err(error) => panic!("failed to start resident bridge: {error}"),
    };
    let client = BridgeClient::discover(&project_dir)
        .unwrap()
        .expect("resident bridge");
    let track = TrackId::from_uuid(Uuid::new_v4());

    let proposal = client
        .propose_commands(add_track_batch(track, "MCP proposed track"), None)
        .unwrap();
    assert_eq!(facade.list_drafts().unwrap().len(), 1);

    facade.adopt_draft(proposal.draft_id, false).unwrap();
    assert!(facade.list_drafts().unwrap().is_empty());

    let history = client.get_history(10).unwrap();
    assert_eq!(history.entries.len(), 1);
    assert!(matches!(
        &history.entries[0].actor,
        float_core::Actor::AI { session_id } if !session_id.is_empty()
    ));
    assert_eq!(history.entries[0].label, "MCP proposed track");
}

#[test]
fn resident_http_server_revalidates_grants_on_every_request() {
    let (_fixture, _temp, service, _facade, drafts) = setup();
    let api: Arc<dyn ToolApiBackend> = Arc::new(ToolApi::new_with_draft_store(
        service,
        "resident-http-test",
        PermissionLevel::ProposeOnly,
        None,
        drafts,
    ));
    let auth = HttpAuthRegistry::default();
    let (grant, token) = auth.issue_named_connection_token("Resident E2E");
    let server = match ResidentHttpServer::start(api, auth.clone()) {
        Ok(server) => server,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("skipping resident HTTP test: loopback bind is not permitted");
            return;
        }
        Err(error) => panic!("failed to start resident HTTP server: {error}"),
    };
    let address = server.address().expect("resident HTTP address");
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "desktop-resident-e2e", "version": "1"}
        }
    })
    .to_string();

    assert_ne!(
        send_http_request(address, "http://127.0.0.1", &token, &body),
        401
    );
    assert_ne!(
        send_http_request(address, "http://127.0.0.1", &token, &body),
        401
    );
    assert!((400..500).contains(&send_http_request(
        address,
        "https://attacker.invalid",
        &token,
        &body,
    )));
    assert!(auth.revoke_grant(&grant.id));
    assert_eq!(
        send_http_request(address, "http://127.0.0.1", &token, &body),
        401
    );
}

fn send_http_request(address: SocketAddr, origin: &str, token: &str, body: &str) -> u16 {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .unwrap();
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {origin}\r\nAuthorization: Bearer {token}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nMCP-Protocol-Version: 2025-06-18\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        address.port(),
        body.len()
    )
    .unwrap();
    let mut response = [0_u8; 4_096];
    let read = stream.read(&mut response).unwrap();
    String::from_utf8_lossy(&response[..read])
        .lines()
        .next()
        .and_then(|line| line.split_ascii_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .unwrap()
}

#[test]
fn phase_zero_import_mix_transport_undo_and_save_flow() {
    let (_fixture, temp, _service, facade, _drafts) = setup();
    let wav = temp.path().join("manual-flow.wav");
    let mut writer = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..4_800 {
        writer.write_sample::<i16>(0).unwrap();
    }
    writer.finalize().unwrap();

    facade.import_media_path(&wav).unwrap();
    let imported = facade.query_state().unwrap();
    assert_eq!(imported.revision, 1);
    assert_eq!(imported.tracks.len(), 1);
    assert_eq!(imported.tracks[0].clips.len(), 1);
    let track = imported.tracks[0].track_id;

    facade
        .apply_batch(Batch::new(
            "Mute imported track",
            vec![Command::SetTrackParam(SetTrackParam {
                track,
                value: TrackParam::Mute(true),
            })],
        ))
        .unwrap();
    assert!(facade.query_state().unwrap().tracks[0].mute);

    facade.undo(false).unwrap();
    assert!(!facade.query_state().unwrap().tracks[0].mute);
    assert!(
        facade
            .transport_control(float_desktop::TransportAction::Play)
            .unwrap()
            .playing
    );
    assert_eq!(facade.save_project().unwrap(), 3);
    assert!(temp.path().join("facade.floatproj/project.json").is_file());
}

#[test]
fn transport_meter_batch_updates_beat_display_and_survives_save_and_undo() {
    use float_core::{
        ActionSource, AddMeterChange, BeatTick, MeterChangeId, SetMeterChangeValue, TimeSignature,
    };
    use float_desktop::TransportAction;

    let (_fixture, temp, service, facade, _drafts) = setup();
    let id = MeterChangeId::from_uuid(Uuid::from_u128(0x1217));
    let anchor = 3 * float_core::TICKS_PER_QUARTER;
    facade
        .apply_batch(Batch::new(
            "Add meter point",
            vec![Command::AddMeterChange(AddMeterChange {
                id,
                position: BeatTick::new(anchor).unwrap(),
                numerator: 3,
                denominator: 4,
            })],
        ))
        .unwrap();

    // One quarter note after a meter change that cuts the origin's 4/4 bar short.
    let snapshot = service.snapshot().unwrap();
    let sample = snapshot
        .project()
        .meta()
        .tempo_map()
        .beat_to_sample(BeatTick::new(anchor + float_core::TICKS_PER_QUARTER).unwrap())
        .get() as u64;
    facade
        .transport_control(TransportAction::Seek { sample })
        .unwrap();
    let before = facade.query_state().unwrap().transport.musical;
    assert_eq!((before.bar, before.beat, before.tick), (2, 2, 0));

    let edit = Batch::new(
        "Meter",
        vec![Command::SetMeterChangeValue(SetMeterChangeValue {
            id,
            numerator: 7,
            denominator: 8,
            beat_groups: vec![2, 2, 3],
        })],
    );
    let revision = snapshot.revision().get();
    assert!(
        facade
            .apply_batch_with_metadata(edit.clone(), ActionSource::Ui, None, Some(revision - 1))
            .is_err()
    );
    facade
        .apply_batch_with_metadata(edit, ActionSource::Ui, None, Some(revision))
        .unwrap();
    let state = facade.query_state().unwrap();
    let position = state.transport.musical;
    assert_eq!((position.bar, position.beat, position.tick), (2, 3, 0));
    let grouped = TimeSignature::with_beat_groups(7, 8, &[2, 2, 3]).unwrap();
    assert_eq!(state.meter_segments[1].time_signature(), grouped);
    facade.save_project().unwrap();
    let reloaded = float_persist::load_project(temp.path().join("facade.floatproj"));
    let loaded = reloaded.loaded().expect("saved project must reload");
    assert_eq!(
        loaded.project().meta().meter_map().segments()[1].time_signature(),
        grouped
    );

    facade.undo(false).unwrap();
    let state = facade.query_state().unwrap();
    assert_eq!(state.transport.musical.beat, 2);
    assert_eq!(
        state.meter_segments[1].time_signature(),
        TimeSignature::new(3, 4).unwrap()
    );
}

#[test]
fn split_clip_round_trips_through_undo_and_redo() {
    let (_fixture, temp, _service, facade, _drafts) = setup();
    let wav = temp.path().join("split-flow.wav");
    let mut writer = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..4_800 {
        writer.write_sample::<i16>(0).unwrap();
    }
    writer.finalize().unwrap();

    facade.import_media_path(&wav).unwrap();
    let imported = facade.query_state().unwrap();
    let track = &imported.tracks[0];
    let clip = track.clips[0].clip_id;
    let right = ClipId::from_uuid(Uuid::new_v4());

    facade
        .apply_batch(Batch::new(
            "Split imported clip",
            vec![Command::SplitClip(SplitClip {
                clip,
                right_clip: right,
                at: DurationValue::Samples(2_400),
            })],
        ))
        .unwrap();

    let split = facade.query_state().unwrap();
    assert_eq!(split.tracks[0].clips.len(), 2);

    facade.undo(false).unwrap();
    let undone = facade.query_state().unwrap();
    assert_eq!(undone.tracks[0].clips.len(), 1);

    facade.redo(false).unwrap();
    let redone = facade.query_state().unwrap();
    assert_eq!(redone.tracks[0].clips.len(), 2);
}

#[test]
fn consolidate_bakes_clip_state_and_undo_restores_original_waveform() {
    let (_fixture, temp, service, facade, _drafts) = setup();
    let wav = temp.path().join("consolidate-flow.wav");
    let mut writer = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for frame in 0..4_800 {
        let sample = ((frame as f32 * 0.031).sin() * 12_000.0) as i16;
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    facade.import_media_path(&wav).unwrap();
    let original_clip = facade.query_state().unwrap().tracks[0].clips[0].clip_id;
    facade
        .apply_batch(Batch::new(
            "prepare consolidate",
            vec![
                Command::SetClipGain(SetClipGain {
                    clip: original_clip,
                    gain: Db::new(-6.0).unwrap(),
                }),
                Command::SetClipReversed(SetClipReversed {
                    clip_id: original_clip,
                    reversed: true,
                }),
            ],
        ))
        .unwrap();
    let before = service.render_current(0, 4_800).unwrap().samples;
    facade.consolidate_clips(vec![original_clip]).unwrap();
    let consolidated = facade.query_state().unwrap();
    assert_eq!(consolidated.tracks[0].clips.len(), 1);
    assert_ne!(consolidated.tracks[0].clips[0].clip_id, original_clip);
    let after = service.render_current(0, 4_800).unwrap().samples;
    assert_eq!(before.len(), after.len());
    for (expected, actual) in before.iter().zip(&after) {
        assert!((expected - actual).abs() <= 1.0e-6);
    }
    facade.undo(true).unwrap();
    let undone = facade.query_state().unwrap();
    assert_eq!(undone.tracks[0].clips[0].clip_id, original_clip);
    assert_eq!(service.render_current(0, 4_800).unwrap().samples, before);
}

#[test]
fn frontend_split_clip_json_deserializes_at_the_tauri_core_boundary() {
    let clip = ClipId::from_uuid(Uuid::from_u128(500));
    let right = ClipId::from_uuid(Uuid::from_u128(501));
    let json = serde_json::json!({
        "kind": "split_clip",
        "payload": {
            "clip": clip,
            "right_clip": right,
            "at": { "type": "samples", "value": 2400 }
        }
    });
    let command: Command = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(
        command,
        Command::SplitClip(SplitClip {
            clip,
            right_clip: right,
            at: DurationValue::Samples(2_400),
        })
    );
    assert_eq!(serde_json::to_value(command).unwrap(), json);
}

#[test]
fn detached_editor_commits_one_gesture_rejects_stale_values_and_supports_undo() {
    let (_fixture, _temp, _service, facade, _drafts) = setup();
    let track = TrackId::from_uuid(Uuid::new_v4());
    let instance = float_core::InstanceId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Add instrument",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Midi,
                    name: "Keys".into(),
                }),
                Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance,
                    plugin_id: "builtin:float.synth".into(),
                    at: 0,
                }),
            ],
        ))
        .unwrap();
    let before = facade.plugin_editor_state(instance).unwrap();
    assert_eq!(before.sample_rate, 48_000);
    assert!(
        facade
            .plugin_editor_state_if_changed(
                instance,
                Some(before.revision),
                Some(before.graph_generation)
            )
            .unwrap()
            .is_none()
    );
    // Runtime replacement must invalidate metadata even without a project edit.
    assert!(
        facade
            .plugin_editor_state_if_changed(
                instance,
                Some(before.revision),
                Some(before.graph_generation.wrapping_add(1))
            )
            .unwrap()
            .is_some()
    );
    assert!(
        facade
            .plugin_editor_state_if_changed(instance, None, None)
            .unwrap()
            .is_some()
    );

    let original = before
        .parameters
        .iter()
        .find(|p| p.id == "gain_db")
        .unwrap()
        .value;
    assert!(
        facade
            .set_plugin_editor_parameter(instance, "gain_db".into(), f64::NAN, before.revision)
            .is_err()
    );
    assert!(
        facade
            .set_plugin_editor_parameter(instance, "unknown".into(), 0.0, before.revision)
            .is_err()
    );
    assert_eq!(
        facade.plugin_editor_state(instance).unwrap().revision,
        before.revision
    );
    let changed = facade
        .set_plugin_editor_parameter(instance, "gain_db".into(), -20.0, before.revision)
        .unwrap();
    assert_eq!(changed.revision, before.revision + 1);
    assert_eq!(
        changed
            .parameters
            .iter()
            .find(|p| p.id == "gain_db")
            .unwrap()
            .value,
        -20.0
    );
    assert!(
        facade
            .set_plugin_editor_parameter(instance, "gain_db".into(), -30.0, before.revision)
            .is_err()
    );
    assert_eq!(
        facade.plugin_editor_state(instance).unwrap().revision,
        changed.revision
    );
    facade.undo(false).unwrap();
    assert_eq!(
        facade
            .plugin_editor_state(instance)
            .unwrap()
            .parameters
            .iter()
            .find(|p| p.id == "gain_db")
            .unwrap()
            .value,
        original
    );
    let preset_before = facade.plugin_editor_state(instance).unwrap();
    let invalid_preset = [("gain_db".into(), -12.0), ("attack_ms".into(), -1.0)]
        .into_iter()
        .collect();
    assert!(
        facade
            .set_plugin_editor_parameters(instance, invalid_preset, preset_before.revision)
            .is_err()
    );
    assert_eq!(
        serde_json::to_value(facade.plugin_editor_state(instance).unwrap()).unwrap(),
        serde_json::to_value(&preset_before).unwrap()
    );
    let preset = [("gain_db".into(), -12.0), ("attack_ms".into(), 25.0)]
        .into_iter()
        .collect();
    let applied = facade
        .set_plugin_editor_parameters(instance, preset, preset_before.revision)
        .unwrap();
    assert_eq!(applied.revision, preset_before.revision + 1);
    assert_eq!(
        applied
            .parameters
            .iter()
            .find(|p| p.id == "gain_db")
            .unwrap()
            .value,
        -12.0
    );
    assert_eq!(
        applied
            .parameters
            .iter()
            .find(|p| p.id == "attack_ms")
            .unwrap()
            .value,
        25.0
    );
    facade.undo(false).unwrap();
    let undone = facade.plugin_editor_state(instance).unwrap();
    assert_eq!(
        serde_json::to_value(undone.parameters).unwrap(),
        serde_json::to_value(preset_before.parameters).unwrap()
    );
    let missing = float_core::InstanceId::from_uuid(Uuid::new_v4());
    assert!(facade.plugin_editor_state(missing).is_err());
    assert!(
        facade
            .plugin_editor_state_if_changed(
                missing,
                Some(before.revision),
                Some(before.graph_generation)
            )
            .is_err()
    );
    assert!(
        facade
            .set_plugin_editor_parameter(missing, "gain_db".into(), -20.0, changed.revision)
            .is_err()
    );
}

#[test]
fn drum_editor_projects_only_own_midi_and_commits_undoable_pad_switches() {
    let (_fixture, _temp, _service, facade, _drafts) = setup();
    let drums = float_core::InstanceId::from_uuid(Uuid::new_v4());
    let track = TrackId::from_uuid(Uuid::new_v4());
    let other = TrackId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Add drum kit and other track",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Midi,
                    name: "Drums".into(),
                }),
                Command::AddTrack(AddTrack {
                    id: other,
                    kind: TrackKind::Midi,
                    name: "Other".into(),
                }),
                Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance: drums,
                    plugin_id: "builtin:float.drums".into(),
                    at: 0,
                }),
            ],
        ))
        .unwrap();
    let own = float_core::ClipId::from_uuid(Uuid::new_v4());
    facade.create_midi_clip(track, own, 0, 4).unwrap();
    facade
        .create_midi_clip(other, float_core::ClipId::from_uuid(Uuid::new_v4()), 0, 4)
        .unwrap();
    let value = || {
        facade
            .plugin_editor_state(drums)
            .unwrap()
            .parameters
            .into_iter()
            .find(|p| p.id == "kick_mute")
            .unwrap()
            .value
    };
    let before = facade.plugin_editor_state(drums).unwrap();
    assert_eq!(value(), 0.0);
    let projected = before.drum_track.as_ref().unwrap();
    assert_eq!(projected.clips.len(), 1);
    assert_eq!(projected.clips[0].id, own);
    facade
        .set_plugin_editor_parameter(drums, "kick_mute".into(), 1.0, before.revision)
        .unwrap();
    assert_eq!(value(), 1.0);
    facade.undo(false).unwrap();
    assert_eq!(value(), 0.0);
    let peaks = facade
        .plugin_editor_meters(drums)
        .unwrap()
        .drum_peaks
        .unwrap();
    assert!(peaks.pads_db.iter().all(|peak| *peak <= -60.0));
}

#[test]
fn detached_device_editor_reads_meters_and_previews_without_committing() {
    let (_fixture, _temp, _service, facade, _drafts) = setup();
    let track = TrackId::from_uuid(Uuid::new_v4());
    let eq = float_core::InstanceId::from_uuid(Uuid::new_v4());
    let comp = float_core::InstanceId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Add devices",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "Vox".into(),
                }),
                Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance: eq,
                    plugin_id: "builtin:float.eq".into(),
                    at: 0,
                }),
                Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance: comp,
                    plugin_id: "builtin:float.comp".into(),
                    at: 1,
                }),
            ],
        ))
        .unwrap();
    let eq_meters = facade.plugin_editor_meters(eq).unwrap();
    assert_eq!(eq_meters.instance_id, eq);
    let spectrum = eq_meters
        .spectrum
        .expect("EQ editor receives analyzer data");
    assert_eq!(spectrum.input_db.len(), spectrum.output_db.len());
    assert!((spectrum.input_db.len() as f32 - 1.0) * spectrum.bin_hz >= 20_000.0);
    assert!((spectrum.input_db.len() as f32 - 2.0) * spectrum.bin_hz < 20_000.0);
    let comp_meters = facade.plugin_editor_meters(comp).unwrap();
    assert!(comp_meters.spectrum.is_none());
    assert_eq!(comp_meters.gain_reduction_db, Some(0.0));

    let before = facade.plugin_editor_state(eq).unwrap();
    assert!(
        facade
            .preview_plugin_editor_parameter(eq, "low_gain_db".into(), -6.0)
            .unwrap()
    );
    assert!(
        !facade
            .preview_plugin_editor_parameter(eq, "low_gain_db".into(), 60.0)
            .unwrap()
    );
    let after = facade.plugin_editor_state(eq).unwrap();
    assert_eq!(after.revision, before.revision, "previews never commit");
    assert_eq!(
        serde_json::to_value(after.parameters).unwrap(),
        serde_json::to_value(before.parameters).unwrap()
    );
    let missing = float_core::InstanceId::from_uuid(Uuid::new_v4());
    assert!(facade.plugin_editor_meters(missing).is_err());
    assert!(
        !facade
            .preview_plugin_editor_parameter(missing, "mix".into(), 0.5)
            .unwrap()
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Apple AU LowPass component and a freshly built float-plugin-host"]
fn live_au_editor_and_tool_metadata_keep_display_domain_ranges() {
    let (_fixture, _temp, _service, facade, _drafts) = setup();
    let track = TrackId::from_uuid(Uuid::new_v4());
    let instance = float_core::InstanceId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Add Apple low pass",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "AU".into(),
                }),
                Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance,
                    plugin_id: "au:aufx:lpas:appl".into(),
                    at: 0,
                }),
            ],
        ))
        .unwrap();
    let state = facade.plugin_editor_state(instance).unwrap();
    assert!(
        !state.parameters.is_empty(),
        "AU must actually instantiate, not degrade"
    );
    let cutoff = state
        .parameters
        .iter()
        .find(|p| p.maximum > 1000.0)
        .expect("frequency parameter");
    let metadata = facade.parameter_metadata().unwrap();
    let meta_id = format!("{}:{}", instance.as_uuid(), cutoff.id);
    let exposed = metadata
        .iter()
        .find(|p| p.id == meta_id)
        .expect("AU numeric parameter ID");
    assert_eq!(exposed.maximum, cutoff.maximum);
    assert_eq!(exposed.minimum, cutoff.minimum);
    let value = (cutoff.minimum + cutoff.maximum) * 0.5;
    let after = facade
        .set_plugin_editor_parameter(instance, cutoff.id.clone(), value, state.revision)
        .unwrap();
    assert_eq!(
        after
            .parameters
            .iter()
            .find(|p| p.id == cutoff.id)
            .unwrap()
            .value,
        value
    );
    facade.save_project().unwrap();
}

#[test]
fn compare_preview_returns_analysis_only_and_serves_lazy_audio() {
    let (_guard, _temp, _service, facade, _drafts) = setup();
    let track_id = TrackId::from_uuid(Uuid::new_v4());
    let proposal = facade
        .propose_ai_batch(add_track_batch(track_id, "Preview Flow Track"))
        .unwrap();

    // 1. compare_preview with automatic range resolution
    let compared = facade.compare_preview(proposal.draft_id, None).unwrap();
    // Audio vectors must be empty in returned ComparePreviewResult (analysis-only)
    assert!(
        compared.base.audio.is_empty(),
        "base audio should be omitted from analysis result"
    );
    assert!(
        compared.proposed.audio.is_empty(),
        "proposed audio should be omitted from analysis result"
    );
    assert!(compared.base.range.end_sample > compared.base.range.start_sample);

    // Verify JSON serialization omits audio field
    let json_val = serde_json::to_value(&compared).unwrap();
    assert!(json_val.get("base").unwrap().get("audio").is_none());
    assert!(json_val.get("proposed").unwrap().get("audio").is_none());

    // 2. get_preview_audio retrieves lazy binary PCM
    let base_bytes = facade
        .get_preview_audio(
            proposal.draft_id,
            float_tools::PreviewAudioTarget::Base,
            None,
        )
        .unwrap();
    let proposed_bytes = facade
        .get_preview_audio(
            proposal.draft_id,
            float_tools::PreviewAudioTarget::Proposed,
            None,
        )
        .unwrap();
    assert!(!base_bytes.is_empty());
    assert_eq!(base_bytes.len() % 4, 0, "must be valid f32 byte stream");
    assert!(!proposed_bytes.is_empty());
    assert_eq!(proposed_bytes.len() % 4, 0, "must be valid f32 byte stream");
}

#[test]
fn immutable_prior_history_is_shared_without_changing_its_json_array_contract() {
    let (_fixture, _temp, _service, facade, _drafts) = setup();
    let first = facade.query_state().unwrap();
    let second = facade.query_state().unwrap();
    assert!(Arc::ptr_eq(&first.prior_history, &second.prior_history));
    assert!(serde_json::to_value(&first).unwrap()["prior_history"].is_array());
}

#[test]
fn incomplete_vendor_capture_saves_arrangement_and_keeps_the_session_dirty() {
    let (_fixture, temp, _service, facade, _drafts) = setup();
    let track = TrackId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Unavailable plug-in",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "Audio".into(),
                }),
                Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance: float_core::InstanceId::from_uuid(Uuid::new_v4()),
                    plugin_id: "vst3:dev.floatdaw.missing-gui-audit-plugin".into(),
                    at: 0,
                }),
            ],
        ))
        .unwrap();
    assert!(
        !facade
            .query_state()
            .unwrap()
            .plugin_state_capture_incomplete
    );
    let recovery = facade.autosave(1).unwrap();
    assert!(recovery.exists());
    let after_autosave = facade.query_state().unwrap();
    assert!(after_autosave.plugin_state_capture_incomplete);
    assert!(after_autosave.has_unsaved_changes);
    facade.save_project().unwrap();
    let state = facade.query_state().unwrap();
    assert!(state.plugin_state_capture_incomplete);
    assert!(state.has_unsaved_changes);
    assert!(facade.has_unsaved_changes().unwrap());
    let loaded = float_persist::load_project(temp.path().join("facade.floatproj"))
        .into_loaded()
        .unwrap();
    assert_eq!(loaded.project().tracks().len(), 1);
    assert!(matches!(
        facade.save_complete_project(),
        Err(float_desktop::DesktopError::PluginStateIncomplete)
    ));
}

/// Minimal Standard MIDI File writer for import tests.
mod smf_fixture {
    pub fn vlq(mut value: u32) -> Vec<u8> {
        let mut bytes = vec![(value & 0x7f) as u8];
        value >>= 7;
        while value > 0 {
            bytes.insert(0, ((value & 0x7f) as u8) | 0x80);
            value >>= 7;
        }
        bytes
    }

    pub fn event(delta: u32, data: &[u8]) -> Vec<u8> {
        let mut bytes = vlq(delta);
        bytes.extend_from_slice(data);
        bytes
    }

    pub fn named(name: &str) -> Vec<u8> {
        let mut bytes = event(0, &[0xff, 0x03, name.len() as u8]);
        bytes.extend_from_slice(name.as_bytes());
        bytes
    }

    pub fn file(format: u16, ppq: u16, tracks: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = b"MThd".to_vec();
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&format.to_be_bytes());
        bytes.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&ppq.to_be_bytes());
        for track in tracks {
            let mut body = track.clone();
            body.extend(event(0, &[0xff, 0x2f, 0x00]));
            bytes.extend_from_slice(b"MTrk");
            bytes.extend_from_slice(&(body.len() as u32).to_be_bytes());
            bytes.extend(body);
        }
        bytes
    }

    /// Format 1: conductor at 90 BPM in 3/4 with a change to 60 BPM after two quarters,
    /// a named piano part, and a channel-10 drum part.
    pub fn arrangement() -> Vec<u8> {
        let mut conductor = event(0, &[0xff, 0x51, 0x03, 0x0a, 0x2c, 0x2b]); // 666_667 µs ≈ 90
        conductor.extend(event(0, &[0xff, 0x58, 0x04, 0x03, 0x02, 0x18, 0x08]));
        conductor.extend(event(960, &[0xff, 0x51, 0x03, 0x0f, 0x42, 0x40])); // 60 BPM
        let mut piano = named("Piano");
        piano.extend(event(0, &[0x90, 60, 100]));
        piano.extend(event(480, &[0x80, 60, 0]));
        piano.extend(event(0, &[0xb0, 64, 127]));
        let mut drums = event(0, &[0x99, 36, 110]);
        drums.extend(event(240, &[0x89, 36, 0]));
        file(1, 480, &[conductor, piano, drums])
    }
}

#[test]
fn midi_file_import_creates_one_track_per_part_in_one_undo_step() {
    let (_fixture, temp, service, facade, _drafts) = setup();
    let path = temp.path().join("song.mid");
    std::fs::write(&path, smf_fixture::arrangement()).unwrap();

    let info = facade
        .inspect_import_files(std::slice::from_ref(&path), 0)
        .unwrap();
    assert_eq!(info[0].kind, float_desktop::ImportFileKind::Midi);
    let parts: Vec<_> = info[0]
        .midi_parts
        .iter()
        .map(|part| (part.name.as_str(), part.note_count, part.percussion))
        .collect();
    assert_eq!(parts, vec![("Piano", 1, false), ("song", 1, true)]);
    let tempo = info[0].tempo.as_ref().expect("the file declares a tempo");
    assert_eq!(tempo.source, float_desktop::ImportTempoSource::MidiFile);
    assert!((tempo.bpm - 90.0).abs() < 0.01);
    assert_eq!((tempo.numerator, tempo.denominator), (Some(3), Some(4)));
    assert_eq!(tempo.later_tempo_changes, 1);
    assert!(!tempo.matches_project);
    // Inspection never edits.
    assert!(facade.query_state().unwrap().tracks.is_empty());

    // Two quarters at the default 120 BPM / 48 kHz.
    facade.import_midi_file(&path, None, 48_000).unwrap();
    let state = facade.query_state().unwrap();
    assert_eq!(state.tracks.len(), 2);
    assert_eq!(state.tracks[0].name, "Piano");
    assert_eq!(state.tracks[0].kind, TrackKind::Midi);
    let instruments: Vec<_> = state
        .tracks
        .iter()
        .map(|track| track.effects[0].plugin_id().id.clone())
        .collect();
    assert_eq!(instruments, vec!["float.synth", "float.drums"]);
    let float_core::ClipContent::Midi(piano) = &state.tracks[0].clips[0].content else {
        panic!("expected a MIDI clip");
    };
    assert_eq!(piano.notes.len(), 1);
    assert_eq!(piano.notes[0].key, 60);
    assert_eq!(piano.notes[0].len.get(), float_core::TICKS_PER_QUARTER);
    assert_eq!(piano.events.len(), 1);
    // Clip length rounds the end-of-track up to whole quarters.
    assert_eq!(piano.local_len.get(), 2 * float_core::TICKS_PER_QUARTER);
    assert!(matches!(
        state.tracks[0].clips[0].placement,
        float_core::ClipPlacement::Musical { start } if start.get() == 2 * float_core::TICKS_PER_QUARTER
    ));
    // Importing notes does not touch the project tempo.
    let snapshot = service.snapshot().unwrap();
    assert_eq!(snapshot.project().meta().tempo_map().segments().len(), 1);

    // Undoing track creation deletes tracks, which the UI confirms first.
    facade.undo(true).unwrap();
    assert!(facade.query_state().unwrap().tracks.is_empty());
}

#[test]
fn single_part_midi_lands_on_the_target_midi_track() {
    let (_fixture, temp, _service, facade, _drafts) = setup();
    let path = temp.path().join("lead.mid");
    let mut lead = smf_fixture::event(0, &[0x90, 72, 90]);
    lead.extend(smf_fixture::event(96, &[0x80, 72, 0]));
    std::fs::write(&path, smf_fixture::file(0, 96, &[lead])).unwrap();

    let track = TrackId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Add MIDI track",
            vec![Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "Lead".to_owned(),
            })],
        ))
        .unwrap();
    facade.import_midi_file(&path, Some(track), 0).unwrap();
    let state = facade.query_state().unwrap();
    assert_eq!(state.tracks.len(), 1);
    assert_eq!(state.tracks[0].clips.len(), 1);
    assert!(
        state.tracks[0].effects.is_empty(),
        "the existing track keeps its chain"
    );
}

#[test]
fn adopting_a_midi_tempo_map_anchors_it_at_the_drop_position() {
    let (_fixture, temp, service, facade, _drafts) = setup();
    let path = temp.path().join("song.mid");
    std::fs::write(&path, smf_fixture::arrangement()).unwrap();

    // Dropped at the project start: the file's map becomes the project's map.
    let applied = facade.apply_import_tempo(&path, 0).unwrap();
    assert_eq!(applied.anchor_sample, 0);
    assert!(applied.commit.is_some());
    let snapshot = service.snapshot().unwrap();
    let meta = snapshot.project().meta();
    let segments: Vec<_> = meta
        .tempo_map()
        .segments()
        .iter()
        .map(|segment| (segment.start_beat().get(), segment.bpm()))
        .collect();
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0].0, 0);
    assert!((segments[0].1 - 90.0).abs() < 0.01);
    assert_eq!(segments[1], (2 * float_core::TICKS_PER_QUARTER, 60.0));
    let signature = meta
        .meter_map()
        .time_signature_at(float_core::BeatTick::ZERO);
    assert_eq!((signature.numerator(), signature.denominator()), (3, 4));

    // The same tempo again is a no-op rather than an empty undo step.
    let again = facade.apply_import_tempo(&path, 0).unwrap();
    assert!(again.commit.is_none());

    // One undo step restores the default tempo and meter.
    facade.undo(false).unwrap();
    let snapshot = service.snapshot().unwrap();
    assert_eq!(snapshot.project().meta().tempo_map().segments().len(), 1);
    assert_eq!(
        snapshot.project().meta().tempo_map().segments()[0].bpm(),
        120.0
    );
}

#[test]
fn adopting_an_audio_tempo_later_in_the_project_keeps_the_drop_bar() {
    let (_fixture, temp, service, facade, _drafts) = setup();
    let path = temp.path().join("Drums 100 BPM.wav");
    let mut writer = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..480 {
        writer.write_sample(0i16).unwrap();
    }
    writer.finalize().unwrap();

    let info = facade
        .inspect_import_files(std::slice::from_ref(&path), 0)
        .unwrap();
    let tempo = info[0].tempo.as_ref().unwrap();
    assert_eq!(tempo.source, float_desktop::ImportTempoSource::FileName);
    assert_eq!(tempo.bpm, 100.0);

    // Bar 3 at 120 BPM in 4/4: eight quarters = 4 s = 192 000 samples.
    let applied = facade.apply_import_tempo(&path, 192_000).unwrap();
    // The project start keeps 120 BPM; the change starts on the drop bar, which therefore
    // stays at the same sample.
    assert_eq!(applied.anchor_sample, 192_000);
    let snapshot = service.snapshot().unwrap();
    let segments: Vec<_> = snapshot
        .project()
        .meta()
        .tempo_map()
        .segments()
        .iter()
        .map(|segment| (segment.start_beat().get(), segment.bpm()))
        .collect();
    assert_eq!(
        segments,
        vec![(0, 120.0), (8 * float_core::TICKS_PER_QUARTER, 100.0)]
    );
}

#[test]
fn inspection_reports_unsupported_and_broken_files_without_failing_the_batch() {
    let (_fixture, temp, _service, facade, _drafts) = setup();
    let text = temp.path().join("readme.txt");
    std::fs::write(&text, b"hello").unwrap();
    let broken = temp.path().join("broken.mid");
    std::fs::write(&broken, b"MThd\0\0").unwrap();
    // A pattern without tempo events falls back to the tempo in its name.
    let pattern = temp.path().join("Groove 63bpm_4bar.mid");
    let mut notes = smf_fixture::event(0, &[0x90, 36, 100]);
    notes.extend(smf_fixture::event(96, &[0x80, 36, 0]));
    std::fs::write(&pattern, smf_fixture::file(0, 96, &[notes])).unwrap();
    let info = facade
        .inspect_import_files(&[text, broken, pattern], 0)
        .unwrap();
    assert_eq!(info[0].kind, float_desktop::ImportFileKind::Unsupported);
    assert_eq!(info[1].kind, float_desktop::ImportFileKind::Midi);
    assert!(info[1].error.is_some());
    assert!(info[1].tempo.is_none());
    let named = info[2].tempo.as_ref().unwrap();
    assert_eq!(named.source, float_desktop::ImportTempoSource::FileName);
    assert_eq!(named.bpm, 63.0);
}

#[test]
fn arrangement_duplicates_and_pastes_edited_sources_with_atomic_overlap_cleanup() {
    let (_fixture, _temp, service, facade, _drafts) = setup();
    let track = TrackId::from_uuid(Uuid::new_v4());
    let source = ClipId::from_uuid(Uuid::new_v4());
    let pasted = ClipId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Track",
            vec![Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "Notes".into(),
            })],
        ))
        .unwrap();
    facade.create_midi_clip(track, source, 0, 1).unwrap();
    facade
        .apply_batch(single_note_batch(source, "Copy these notes", 1))
        .unwrap();
    let copied = service.snapshot().unwrap();
    let duplicate = serde_json::json!({"kind":"duplicate_clip", "payload": {
        "source_clip_id":source, "new_clip_id":pasted, "target_track_id":track,
        "at":{"type":"musical", "start":0}
    }});
    let mut paste = duplicate.clone();
    paste["payload"]["clipboard"] = serde_json::json!({"revision":copied.revision().get()});
    let remove = Command::DeleteClip(float_core::DeleteClip { clip: source });
    let batch = |json, cleanup| {
        Batch::new(
            "Arrange",
            vec![serde_json::from_value(json).unwrap(), cleanup],
        )
    };
    assert!(
        facade
            .apply_internal_arrangement_batch(Batch::new("Delete only", vec![remove.clone()]))
            .is_err()
    );
    assert!(
        facade
            .apply_internal_arrangement_batch(batch(
                duplicate.clone(),
                Command::DeleteTrack(DeleteTrack { track })
            ))
            .is_err()
    );
    assert_eq!(service.snapshot().unwrap().revision(), copied.revision());
    facade
        .apply_internal_arrangement_batch(batch(duplicate, remove.clone()))
        .unwrap();
    facade.undo(false).unwrap();
    assert_eq!(service.snapshot().unwrap().project(), copied.project());
    facade
        .apply_batch(single_note_batch(source, "Edit original", 2))
        .unwrap();
    let edited = service.snapshot().unwrap();
    facade
        .apply_internal_arrangement_batch(batch(paste, remove))
        .unwrap();
    let after = service.snapshot().unwrap();
    assert!(after.project().clip(source).is_none());
    assert_eq!(
        after.project().clip(pasted).unwrap().1.content,
        copied.project().clip(source).unwrap().1.content
    );
    facade.undo(false).unwrap();
    assert_eq!(service.snapshot().unwrap().project(), edited.project());
}

#[test]
fn duplicate_tracks_facade_copies_one_selection_with_revision_fence_and_one_undo() {
    let (_fixture, temp, service, facade, _drafts) = setup();
    let a = TrackId::from_uuid(Uuid::new_v4());
    let b = TrackId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Copy sources",
            vec![
                Command::AddTrack(AddTrack {
                    id: a,
                    kind: TrackKind::Audio,
                    name: "A".into(),
                }),
                Command::AddTrack(AddTrack {
                    id: b,
                    kind: TrackKind::Bus,
                    name: "B".into(),
                }),
            ],
        ))
        .unwrap();
    let before = service.snapshot().unwrap();
    let revision = before.revision().get();
    for (ids, base) in [
        (vec![a, b], revision - 1),
        (vec![a, a], revision),
        (vec![a, TrackId::from_uuid(Uuid::new_v4())], revision),
        (vec![], revision),
    ] {
        assert!(facade.duplicate_tracks(ids, base, true).is_err());
        let after = service.snapshot().unwrap();
        assert_eq!(after.project(), before.project());
        assert_eq!(after.revision().get(), revision);
    }
    let commit = facade
        .duplicate_tracks(vec![a, b], revision, false)
        .unwrap();
    assert_eq!(commit.revision, revision + 1);
    assert_eq!(commit.action.action_id.as_str(), "command.duplicate_tracks");
    let after = service.snapshot().unwrap();
    assert_eq!(
        after.project().tracks().len(),
        before.project().tracks().len() + 2
    );
    assert_eq!(after.history().len(), before.history().len() + 1);
    facade.undo(true).unwrap();
    assert_eq!(service.snapshot().unwrap().project(), before.project());
    facade.redo(true).unwrap();
    assert_eq!(service.snapshot().unwrap().project(), after.project());
    facade.save_project().unwrap();
    let loaded = float_persist::load_project(temp.path().join("facade.floatproj"))
        .into_loaded()
        .unwrap();
    assert_eq!(loaded.project(), after.project());
}

fn single_note_batch(clip: ClipId, label: &str, count: usize) -> Batch {
    let commands = (0..count)
        .map(|index| {
            let step = i64::try_from(index / 64).unwrap();
            let key = 36 + u8::try_from(index % 64).unwrap();
            Command::AddNotes(float_core::AddNotes {
                clip,
                notes: vec![float_core::Note::new(
                    float_core::BeatTick::new(step * 60).unwrap(),
                    float_core::BeatTick::new(30).unwrap(),
                    key,
                    100,
                )],
            })
        })
        .collect();
    Batch::new(label, commands)
}

/// The WebView/floatctl `apply_batch` entry shares the Production/Agent API budget
/// (`float_tools::DEFAULT_MAX_BATCH_SIZE`), so one user edit with more than 64 commands commits,
/// a batch above the shared limit leaves state and history untouched, and the largest accepted
/// batch is one Undo step.
#[test]
fn apply_batch_entry_uses_the_shared_api_batch_budget() {
    let (_fixture, _temp, service, facade, _drafts) = setup();
    assert_eq!(float_tools::DEFAULT_MAX_BATCH_SIZE, 4096);
    let track = TrackId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Add MIDI track",
            vec![Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "Notes".to_owned(),
            })],
        ))
        .unwrap();
    let clip = ClipId::from_uuid(Uuid::new_v4());
    facade.create_midi_clip(track, clip, 0, 4).unwrap();

    // 65 commands: above the former WebView-only limit of 64.
    let before_65 = service.snapshot().unwrap();
    let commit = facade
        .apply_batch_with_metadata(
            single_note_batch(clip, "Paste 65 notes", 65),
            float_core::ActionSource::Ui,
            None,
            Some(before_65.revision().get()),
        )
        .unwrap();
    assert_eq!(commit.revision, before_65.revision().get() + 1);
    facade.undo(false).unwrap();
    assert_eq!(service.snapshot().unwrap().project(), before_65.project());

    // One above the shared limit is rejected without a partial commit or history entry.
    let before = service.snapshot().unwrap();
    let rejected = facade.apply_batch(single_note_batch(clip, "Too many notes", 4097));
    assert!(rejected.is_err(), "4097 commands must be rejected");
    let after_reject = service.snapshot().unwrap();
    assert_eq!(after_reject.project(), before.project());
    assert_eq!(after_reject.revision(), before.revision());
    assert_eq!(after_reject.history().len(), before.history().len());

    // Exactly the shared limit commits atomically and returns in one Undo.
    let commit = facade
        .apply_batch(single_note_batch(clip, "Paste 4096 notes", 4096))
        .unwrap();
    assert_eq!(commit.revision, before.revision().get() + 1);
    let applied = service.snapshot().unwrap();
    assert_eq!(applied.history().len(), before.history().len() + 1);
    let notes = applied
        .project()
        .tracks()
        .iter()
        .flat_map(|track| track.clips())
        .find(|candidate| candidate.id == clip)
        .map(|clip| match &clip.content {
            float_core::ClipContent::Midi(content) => content.notes.len(),
            _ => 0,
        })
        .unwrap();
    assert_eq!(notes, 4096);
    facade.undo(false).unwrap();
    assert_eq!(service.snapshot().unwrap().project(), before.project());
    facade.redo(false).unwrap();
    assert_eq!(service.snapshot().unwrap().project(), applied.project());
}

/// The destructive-approval retry (`confirm_destructive`) shares the `apply_batch` budget.
///
/// Since ADR-0132 every `Command` is reversible, so only retiring a live external plug-in whose
/// state cannot be captured makes an edit need confirmation; this headless fixture has no live
/// external instance. The retry therefore must get past the batch-size check and stop at the
/// confirmation-target check (`NotDestructive`), whether or not the user confirmed, and a batch
/// above the shared limit must fail on size. Neither may commit or record history.
#[test]
fn destructive_confirmation_retry_uses_the_shared_api_batch_budget() {
    let (_fixture, _temp, service, facade, _drafts) = setup();
    let track = TrackId::from_uuid(Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Add MIDI track",
            vec![Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "Notes".to_owned(),
            })],
        ))
        .unwrap();
    let clip = ClipId::from_uuid(Uuid::new_v4());
    facade.create_midi_clip(track, clip, 0, 4).unwrap();

    let assert_unchanged = |before: &float_engine::EngineSnapshot| {
        let after = service.snapshot().unwrap();
        assert_eq!(after.project(), before.project());
        assert_eq!(after.revision(), before.revision());
        assert_eq!(after.history().len(), before.history().len());
    };

    for count in [65, 4096] {
        for confirmed in [false, true] {
            let before = service.snapshot().unwrap();
            let result = facade.apply_confirmed_destructive_with_metadata(
                single_note_batch(clip, "Large approval retry", count),
                confirmed,
                float_core::ActionSource::Ui,
                None,
                before.revision().get(),
            );
            assert!(
                matches!(result, Err(float_desktop::DesktopError::NotDestructive)),
                "{count} commands, confirmed={confirmed}: {result:?}"
            );
            assert_unchanged(&before);
        }
    }

    let before = service.snapshot().unwrap();
    let rejected = facade
        .apply_confirmed_destructive(
            single_note_batch(clip, "Too many notes", 4097),
            true,
            before.revision().get(),
        )
        .unwrap_err();
    let rendered = format!("{rejected:?}");
    assert!(
        rendered.contains("BatchTooLarge") && rendered.contains("maximum: 4096"),
        "{rendered}"
    );
    assert_unchanged(&before);
}
