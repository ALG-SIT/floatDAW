//! Public BuiltIn cycle admission and serial render contracts.
use super::*;

fn fixture(midi_only: bool, pan: bool) -> (Project, PlaybackMedia) {
    let (base, media) = music_flow_project(true, true, false, true, false);
    let mut tracks = base.tracks().to_vec();
    if midi_only {
        tracks.retain(|track| track.kind() != TrackKind::Audio);
    }
    if pan {
        for track in &mut tracks {
            if track.kind() == TrackKind::Master {
                continue;
            }
            let mut value = serde_json::to_value(&track).unwrap();
            value["automation"] = serde_json::json!([{
                "id": track.id().as_uuid(),
                "target": {"kind": "track_pan", "track": track.id()},
                "timebase": "absolute_sample", "state": {"state": "active"},
                "points": [
                    {"at": {"type": "absolute", "start": 0}, "value": -0.75, "curve": {"curve": "hold"}},
                    {"at": {"type": "absolute", "start": 520}, "value": 0.5, "curve": {"curve": "hold"}}
                ]
            }]);
            *track = serde_json::from_value(value).unwrap();
        }
    }
    // 48 kHz / 120 BPM: one sample = 40 ticks. A note active at
    // loop start ends inside the cycle; another crosses the wrap boundary.
    for track in &mut tracks {
        if track.kind() == TrackKind::Midi {
            let mut value = serde_json::to_value(&track).unwrap();
            value["clips"][0]["content"]["value"]["notes"] = serde_json::json!([
                {"channel": 0, "start": 16000, "len": 6000, "key": 60, "velocity": 110},
                {"channel": 0, "start": 24000, "len": 4000, "key": 67, "velocity": 95}
            ]);
            *track = serde_json::from_value(value).unwrap();
            let ClipContent::Midi(midi) = &track.clips()[0].content else {
                panic!("MIDI fixture")
            };
            assert_eq!(midi.notes.len(), 2);
            assert_eq!(midi.notes[0].len.get(), 6000);
        }
    }
    let sends = base
        .mixer()
        .sends()
        .iter()
        .filter(|send| tracks.iter().any(|track| track.id() == send.source))
        .cloned()
        .collect();
    (
        Project::new(
            base.meta().clone(),
            tracks,
            MixerState::with_sends(base.mixer().master_track(), sends),
            if midi_only {
                vec![]
            } else {
                base.pool().to_vec()
            },
        )
        .unwrap(),
        if midi_only {
            PlaybackMedia::new()
        } else {
            media
        },
    )
}

fn open(project: Project, media: PlaybackMedia, root: &std::path::Path) -> EngineService {
    EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        root,
        vec![],
    )
    .unwrap()
}

fn set_loop(service: &mut EngineService, start: u64, end: u64) {
    service
        .apply_batch(
            Batch::new(
                "BuiltIn cycle",
                vec![Command::SetLoopRegion(float_core::SetLoopRegion {
                    enabled: true,
                    start_sample: start,
                    end_sample: end,
                })],
            ),
            service_user_context(1, CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8)),
        )
        .expect("public Music SetLoopRegion must accept this BuiltIn cycle");
}

#[test]
fn music_builtin_cycle_public_midi_only_admission() {
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = fixture(true, false);
    let mut service = open(project, media, dir.path());
    set_loop(&mut service, 460, 640);
    assert!(service.project().loop_region().enabled());
}

#[test]
fn music_builtin_cycle_public_mixed_own_pan_admission() {
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = fixture(false, true);
    let mut service = open(project, media, dir.path());
    set_loop(&mut service, 460, 640);
    assert!(service.project().loop_region().enabled());
}

fn no_alloc(action: impl FnOnce()) {
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(action);
    assert_eq!(assert_no_alloc::violation_count(), 0, "callback alloc/free");
}

fn delayed(project: &Project) -> Project {
    let tracks = project
        .tracks()
        .iter()
        .map(|track| {
            let mut chain = track.chain().to_vec();
            chain.push(EffectInstance::new(
                InstanceId::from_uuid(uuid::Uuid::from_u128(
                    track.id().as_uuid().as_u128() + 0x10000,
                )),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "test.latency".into(),
                },
                "cycle delay",
                match track.kind() {
                    TrackKind::Midi => 37,
                    TrackKind::Bus => 13,
                    TrackKind::Master => 7,
                    _ => 0,
                },
            ));
            Track::from_parts(
                track.id(),
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                chain,
                track.automation().to_vec(),
                TrackMixState::default(),
            )
        })
        .collect();
    Project::new(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        project.pool().to_vec(),
    )
    .unwrap()
}

fn render_blocks(service: &mut EngineService, blocks: &[usize], start: u64) -> Vec<f32> {
    let transport = service.transport();
    transport.seek(start);
    transport.play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut result = vec![];
    for frames in blocks {
        let mut block = vec![0.0; frames * 2];
        no_alloc(|| rt.process(&mut block));
        result.extend(block);
    }
    assert_eq!(
        rt.worker_rendered_track_count(),
        0,
        "MIDI graph must render serially"
    );
    assert!(rt.active_graph_for_test().is_some());
    assert!(result.iter().all(|x| x.is_finite()));
    assert!(result.iter().any(|x| x.abs() > 1e-6));
    result
}

// Before expanding Music admission, exercise the existing serial executor through
// the legacy public service (no synthetic MIDI or transport-map replacement).
#[test]
fn music_builtin_cycle_executor_prequalification() {
    let (project, media) = fixture(true, true);
    let project = delayed(&project);
    let mut legacy = EngineService::new(CommandBus::new(project), media, 16).unwrap();
    set_loop(&mut legacy, 460, 640);
    let pcm = render_blocks(&mut legacy, &[180; 8], 460);
    // Synth reset/chase makes each full cycle deterministic, even while the
    // delayed previous-cycle tail and own-pan content time cross the wrap.
    assert_eq!(&pcm[360 * 2..360 * 3], &pcm[360 * 3..360 * 4]);
}

#[test]
fn music_builtin_cycle_serial_reference_irregular_short_loop_pdc() {
    for midi_only in [true, false] {
        for (start, end, seek) in [(460, 640, 620), (500, 537, 530)] {
            let dir = tempfile::tempdir().unwrap();
            let (project, media) = fixture(midi_only, true);
            let project = delayed(&project);
            let tracks = project
                .tracks()
                .iter()
                .map(|track| {
                    if track.kind() == TrackKind::Master {
                        return track.clone();
                    }
                    let mut value = serde_json::to_value(track).unwrap();
                    let mut fader = value["automation"][0].clone();
                    fader["id"] = serde_json::to_value(uuid::Uuid::from_u128(
                        track.id().as_uuid().as_u128() + 0x20000,
                    ))
                    .unwrap();
                    fader["target"]["kind"] = "track_fader".into();
                    fader["points"][0]["value"] = (-6.0).into();
                    fader["points"][1]["value"] = 1.0.into();
                    value["automation"].as_array_mut().unwrap().push(fader);
                    serde_json::from_value(value).unwrap()
                })
                .collect();
            let project = Project::new(
                project.meta().clone(),
                tracks,
                project.mixer().clone(),
                project.pool().to_vec(),
            )
            .unwrap();
            let mut reference =
                EngineService::new(CommandBus::new(project.clone()), media.clone(), 16).unwrap();
            let mut music = open(project, media, dir.path());
            set_loop(&mut reference, start, end);
            set_loop(&mut music, start, end);
            // Physical callbacks contain several wraps and end on unrelated offsets.
            // The 37-frame cycle is shorter than both callback and total PDC (44).
            let actual = render_blocks(&mut music, &[1024, 17, 511, 248], seek);
            let expected = render_blocks(&mut reference, &[1, 179, 420, 600, 600], seek);
            assert_eq!(
                actual,
                expected,
                "MIDI/Audio/Bus/send/Synth delay/PDC/fader+pan, span {}",
                end - start
            );
        }
    }
}

#[test]
fn music_builtin_cycle_pan_content_time_independent_stereo_oracle() {
    for owner in [TrackKind::Midi, TrackKind::Audio, TrackKind::Bus] {
        let dir = tempfile::tempdir().unwrap();
        let (base, media) = fixture(owner == TrackKind::Midi, true);
        let base = delayed(&base);
        let build = |automated: bool| {
            let tracks = base
                .tracks()
                .iter()
                .map(|track| {
                    Track::from_parts(
                        track.id(),
                        track.kind(),
                        track.name(),
                        if owner != TrackKind::Midi && track.kind() == TrackKind::Midi {
                            vec![]
                        } else {
                            track.clips().to_vec()
                        },
                        track.chain().to_vec(),
                        if automated && track.kind() == owner {
                            track.automation().to_vec()
                        } else {
                            vec![]
                        },
                        TrackMixState::default(),
                    )
                })
                .collect();
            Project::new(
                base.meta().clone(),
                tracks,
                base.mixer().clone(),
                base.pool().to_vec(),
            )
            .unwrap()
        };
        let mut center = open(build(false), media.clone(), dir.path());
        let mut panned = open(build(true), media, dir.path());
        set_loop(&mut center, 460, 640);
        set_loop(&mut panned, 460, 640);
        let dry = render_blocks(&mut center, &[1800], 460);
        let wet = render_blocks(&mut panned, &[1024, 776], 460);
        // Longest source path is Synth(37) + Master(7). Bus(13) and
        // direct paths are PDC-aligned. Pan belongs to that delayed content,
        // NOT to the current timeline position (including after each wrap).
        let mut discriminated = 0;
        for frame in 44..1800 {
            let content = 460 + (frame - 44) % 180;
            let pan = if content < 520 { -0.75 } else { 0.5 };
            let gains = [
                if pan > 0.0 { 1.0 - pan } else { 1.0 },
                if pan < 0.0 { 1.0 + pan } else { 1.0 },
            ];
            for channel in 0..2 {
                let gain = if owner == TrackKind::Bus {
                    (1.0 + gains[channel]) * 0.5
                } else {
                    gains[channel]
                };
                let expected = dry[frame * 2 + channel] * gain;
                let actual = wet[frame * 2 + channel];
                assert!(
                    (actual - expected).abs() < 1e-6,
                    "{owner:?} frame {frame} channel {channel}: {actual} != {expected}"
                );
                if (expected - dry[frame * 2 + channel]).abs() > 1e-6 {
                    discriminated += 1;
                }
            }
        }
        assert!(discriminated > 100, "pan must audibly affect {owner:?}");
    }
}

#[test]
fn music_builtin_cycle_chase_noteoff_and_wrap_are_audible() {
    let render = |chase: bool, hold: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (mut project, media) = fixture(true, false);
        if hold {
            let mut tracks = project.tracks().to_vec();
            let mut value = serde_json::to_value(&tracks[0]).unwrap();
            // Preserve the second note; extend only the mid-cycle note-off.
            value["clips"][0]["content"]["value"]["notes"][0]["len"] = 12000.into();
            tracks[0] = serde_json::from_value(value).unwrap();
            project = Project::new(
                project.meta().clone(),
                tracks,
                project.mixer().clone(),
                vec![],
            )
            .unwrap();
        }
        let mut service = open(project, media, dir.path());
        service.transport().set_note_chase_enabled(chase);
        set_loop(&mut service, 460, 640);
        render_blocks(&mut service, &[180; 8], 460)
    };
    let actual = render(true, false);
    let no_chase = render(false, false);
    let no_off = render(true, true);
    assert!(actual[..180].iter().any(|x| x.abs() > 1e-6));
    assert!(
        no_chase[..180].iter().all(|x| *x == 0.0),
        "mid-note start needs chase"
    );
    assert!(
        actual[182..280]
            .iter()
            .zip(&no_off[182..280])
            .any(|(a, b)| (a - b).abs() > 1e-6),
        "note-off at sample 550 must affect PCM before next note-on"
    );
    // The note at 600 has its note-off outside the loop. Reset+chase at
    // every wrap must eliminate it, not accumulate voices across cycles.
    // The first cycle has only the initial seek/loop-out envelope; later
    // cycles also have the loop-in envelope. Compare like-for-like wraps.
    for cycle in 2..8 {
        assert_eq!(&actual[360..720], &actual[cycle * 360..(cycle + 1) * 360]);
    }
}

#[test]
fn music_builtin_cycle_undo_redo_save_shutdown_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = fixture(true, true);
    let mut service = open(delayed(&project), media, dir.path());
    set_loop(&mut service, 460, 640);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service.undo(&policy, true).unwrap();
    assert!(!service.project().loop_region().enabled());
    assert!(!service.transport().loop_enabled());
    service.redo(&policy, true).unwrap();
    assert!(service.project().loop_region().enabled());
    assert!(service.transport().loop_enabled());
    service.save_project(dir.path(), "builtin-cycle").unwrap();
    let revision = service.bus.revision();
    let expected_project =
        float_persist::serialize_project_json(service.project(), revision, "test").unwrap();
    let expected = render_blocks(&mut service, &[1024, 776], 620);
    service.shutdown().unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(
        float_persist::serialize_project_json(loaded.project(), revision, "test").unwrap(),
        expected_project
    );
    assert!(
        loaded.project().pool().is_empty(),
        "MIDI-only reopen needs no recycled in-memory media"
    );
    let mut reopened = open(loaded.project().clone(), PlaybackMedia::new(), dir.path());
    assert!(reopened.transport().loop_enabled());
    assert_eq!(
        render_blocks(&mut reopened, &[17, 511, 1272], 620),
        expected
    );
    reopened.shutdown().unwrap();
}

#[test]
fn music_builtin_cycle_seek_stop_restart_reference() {
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = fixture(false, true);
    let project = delayed(&project);
    let mut reference =
        EngineService::new(CommandBus::new(project.clone()), media.clone(), 16).unwrap();
    let mut service = open(project, media, dir.path());
    set_loop(&mut service, 460, 640);
    set_loop(&mut reference, 460, 640);
    let a = service.transport();
    let b = reference.transport();
    let mut rt = service.take_rt_processor().unwrap();
    let mut serial = reference.take_rt_processor().unwrap();
    let mut audible = false;
    for step in 0..12 {
        match step {
            0 => {
                a.seek(620);
                b.seek(620);
                a.play();
                b.play();
            }
            3 => {
                a.seek(500);
                b.seek(500);
            }
            4 => {
                let policy = CommandPolicy::for_level(
                    PermissionLevel::ExecuteDestructiveRequiresConfirm,
                    64,
                );
                service.undo(&policy, true).unwrap();
                reference.undo(&policy, true).unwrap();
                assert!(!a.loop_enabled());
            }
            5 => {
                a.stop();
                b.stop();
            }
            6 => {
                let policy = CommandPolicy::for_level(
                    PermissionLevel::ExecuteDestructiveRequiresConfirm,
                    64,
                );
                service.redo(&policy, true).unwrap();
                reference.redo(&policy, true).unwrap();
                assert!(a.loop_enabled());
            }
            7 => {
                a.seek(470);
                b.seek(470);
                a.play();
                b.play();
            }
            9 => {
                a.seek(638);
                b.seek(638);
            }
            _ => {}
        }
        let mut actual = [0.0; 1024];
        let mut expected = [0.0; 1024];
        no_alloc(|| {
            rt.process(&mut actual);
            serial.process(&mut expected);
        });
        assert_eq!(actual, expected, "seek/stop/restart step {step}");
        assert_eq!(a.position(), b.position());
        audible |= actual.iter().any(|x| x.abs() > 1e-6);
        assert_eq!(rt.worker_rendered_track_count(), 0);
    }
    assert!(audible);
}

#[test]
fn music_builtin_cycle_live_ring_offsets_span_multiple_wraps() {
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = fixture(true, true);
    let track = project.tracks()[0].id();
    let mut service = open(delayed(&project), media.clone(), dir.path());
    let mut reference = open(delayed(&project), media, dir.path());
    set_loop(&mut service, 460, 640);
    set_loop(&mut reference, 460, 640);
    for current in [&mut service, &mut reference] {
        current.transport().seek(460);
        current.transport().play();
    }
    let note = |offset, on| crate::BlockEvent {
        sample_offset: offset,
        event: if on {
            crate::RtEvent::NoteOn {
                track,
                key: 72,
                velocity: 120,
            }
        } else {
            crate::RtEvent::NoteOff { track, key: 72 }
        },
    };
    service.event_sender().send(512, note(230, true)).unwrap();
    service.event_sender().send(512, note(350, false)).unwrap();
    let mut rt = service.take_rt_processor().unwrap();
    let mut serial = reference.take_rt_processor().unwrap();
    let mut actual = [0.0; 1024];
    let mut expected = [0.0; 1024];
    no_alloc(|| rt.process(&mut actual));
    no_alloc(|| serial.process(&mut expected[..460]));
    reference.event_sender().send(120, note(0, true)).unwrap();
    no_alloc(|| serial.process(&mut expected[460..700]));
    reference.event_sender().send(162, note(0, false)).unwrap();
    no_alloc(|| serial.process(&mut expected[700..]));
    assert_eq!(
        actual, expected,
        "ring offsets are physical-callback offsets, not loop-chunk offsets"
    );
    assert!(actual.iter().any(|x| x.abs() > 1e-6));
    assert_eq!(rt.worker_rendered_track_count(), 0);
}

#[test]
fn music_builtin_cycle_unsupported_mixed_batches_are_atomic() {
    for case in [
        "looped audio",
        "foreign",
        "Master latency automation",
        "processor latency automation",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (project, media) = fixture(false, true);
        let track = project.tracks()[0].id();
        let master = project.mixer().master_track().unwrap();
        let clip = project.tracks()[0].clips()[0].id;
        let mut control = open(project.clone(), media.clone(), dir.path());
        let mut service = open(project, media, dir.path());
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
        service
            .apply_batch(
                Batch::new(
                    "redo sentinel",
                    vec![Command::RenameTrack(float_core::RenameTrack {
                        track,
                        name: "redo survives rejection".into(),
                    })],
                ),
                service_user_context(1, policy.clone()).with_confirmation(true),
            )
            .unwrap();
        service.undo(&policy, true).unwrap();
        let a = service.transport();
        let b = control.transport();
        a.seek(460);
        b.seek(460);
        a.play();
        b.play();
        let mut rt = service.take_rt_processor().unwrap();
        let mut reference = control.take_rt_processor().unwrap();
        let mut actual = [0.0; 256];
        let mut expected = [0.0; 256];
        no_alloc(|| {
            rt.process(&mut actual);
            reference.process(&mut expected);
        });
        assert_eq!(actual, expected);
        let revision = service.bus.revision();
        let before =
            float_persist::serialize_project_json(service.project(), revision, "test").unwrap();
        let history = service.bus.history().to_vec();
        let cursor = service.bus.history_cursor();
        let generation = service.runtime.graph_generation();
        let published = service.runtime.published_graph_for_test();
        let position = a.position();
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xff01));
        let mut commands = vec![
            Command::RenameTrack(float_core::RenameTrack {
                track,
                name: "must not commit".into(),
            }),
            Command::SetLoopRegion(float_core::SetLoopRegion {
                enabled: true,
                start_sample: 460,
                end_sample: 640,
            }),
        ];
        match case {
            "looped audio" => commands.push(Command::SetClipLoop(float_core::SetClipLoop {
                clip,
                looped: true,
            })),
            // Native VST3/AU cycles are admitted; retained CLAP keeps its refusal.
            "foreign" => commands.push(Command::InsertEffect(float_core::InsertEffect {
                track,
                instance,
                plugin_id: "clap:cycle-unsupported".into(),
                at: 0,
            })),
            // Own Master pan and latency-safe processor lanes are now supported.
            // Preserve the atomic rejection oracle using actual latency controls.
            "Master latency automation" => {
                commands.push(Command::InsertEffect(float_core::InsertEffect {
                    track: master,
                    instance,
                    plugin_id: "builtin:float.limiter".into(),
                    at: 0,
                }));
                commands.push(Command::AddAutomationPoint(
                    float_core::AddAutomationPoint {
                        target: format!("{}:lookahead_ms", instance.as_uuid()),
                        at: ClipPlacement::Absolute {
                            start: SampleTime::ZERO,
                        },
                        value: 0.5,
                        curve: None,
                    },
                ));
            }
            "processor latency automation" => {
                commands.push(Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance,
                    plugin_id: "builtin:float.limiter".into(),
                    at: 0,
                }));
                commands.push(Command::AddAutomationPoint(
                    float_core::AddAutomationPoint {
                        target: format!("{}:lookahead_ms", instance.as_uuid()),
                        at: ClipPlacement::Absolute {
                            start: SampleTime::ZERO,
                        },
                        value: 3.0,
                        curve: None,
                    },
                ));
            }
            _ => unreachable!(),
        }
        let result = service.apply_batch(
            Batch::new(case, commands),
            service_user_context(2, policy.clone()).with_confirmation(true),
        );
        assert!(
            matches!(
                result,
                Err(EngineServiceError::Graph(
                    GraphCompileError::UnsupportedProfile {
                        feature: "loop",
                        ..
                    }
                ))
            ),
            "{case}: {result:?}"
        );
        assert_eq!(service.bus.revision(), revision);
        assert_eq!(
            float_persist::serialize_project_json(service.project(), revision, "test").unwrap(),
            before
        );
        assert_eq!(service.bus.history(), history);
        assert_eq!(service.bus.history_cursor(), cursor);
        assert_eq!(service.runtime.graph_generation(), generation);
        assert!(std::ptr::eq(
            &*published,
            &*service.runtime.published_graph_for_test()
        ));
        assert_eq!(a.position(), position);
        assert!(a.is_playing());
        assert!(!a.loop_enabled());
        no_alloc(|| {
            rt.process(&mut actual);
            reference.process(&mut expected);
        });
        assert_eq!(
            actual, expected,
            "{case}: rejected edit must retain live DSP history"
        );
        service.redo(&policy, true).unwrap();
        assert_eq!(
            service.project().tracks()[0].name(),
            "redo survives rejection"
        );
    }
}
